#![cfg(unix)]

use starbase_process::{ChildExit, SharedChild, SignalType};
use std::process::Stdio;
use tokio::process::Command;

fn spawn_sleep() -> SharedChild {
    SharedChild::new(Command::new("sleep").arg("30").spawn().unwrap())
}

mod shared_child {
    use super::*;

    #[tokio::test]
    async fn returns_a_pid() {
        let child = spawn_sleep();

        assert!(child.id() > 0);

        let _ = child.kill().await;
    }

    #[tokio::test]
    async fn a_wait_is_woken_when_another_handle_reaps_the_child() {
        use std::time::Duration;
        use tokio::time::timeout;

        let child = SharedChild::new(
            Command::new("sh")
                .args(["-c", "read line; exit 0"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdin = child.take_stdin().await.unwrap();
        let waiter = child.clone();
        let waiting = tokio::spawn(async move { waiter.wait().await });

        // Let the wait register with tokio's exit notification
        tokio::task::yield_now().await;

        // Let the child exit, blocking the runtime so tokio can't notice
        drop(stdin);
        std::thread::sleep(Duration::from_millis(200));

        // This reaps the child, which drops the notification the wait was
        // registered with, so the wait must be woken some other way
        child.send_signal(SignalType::Terminate).unwrap();

        let exit = timeout(Duration::from_secs(2), waiting)
            .await
            .expect("the wait was never woken")
            .unwrap()
            .unwrap();

        assert!(matches!(exit, ChildExit::Completed(status) if status.success()));
    }

    #[tokio::test]
    async fn takes_pipes_only_once() {
        let mut command = Command::new("sleep");
        command.arg("30").stdout(Stdio::piped());

        let child = SharedChild::new(command.spawn().unwrap());

        assert!(child.take_stdout().await.is_some());
        assert!(child.take_stdout().await.is_none());
        assert!(child.take_stderr().await.is_none());

        let _ = child.kill().await;
    }

    #[tokio::test]
    async fn takes_stdin_only_once() {
        let mut command = Command::new("cat");
        command.stdin(Stdio::piped());

        let child = SharedChild::new(command.spawn().unwrap());

        assert!(child.take_stdin().await.is_some());
        assert!(child.take_stdin().await.is_none());

        let _ = child.kill().await;
    }

    #[tokio::test]
    async fn takes_stderr_when_piped() {
        let mut command = Command::new("sleep");
        command.arg("30").stderr(Stdio::piped());

        let child = SharedChild::new(command.spawn().unwrap());

        assert!(child.take_stderr().await.is_some());
        assert!(child.take_stderr().await.is_none());

        let _ = child.kill().await;
    }

    async fn assert_kill_while_waiting(capture_output: bool) {
        use std::future::{Future, poll_fn};
        use std::task::Poll;
        use std::time::Duration;

        let child = SharedChild::new(
            Command::new("sleep")
                .arg("30")
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
        );
        let waiter = child.clone();
        let wait = async {
            if capture_output {
                waiter.wait_with_output().await.map(|output| output.exit)
            } else {
                waiter.wait().await
            }
        };
        tokio::pin!(wait);

        // Poll once so the waiter definitely owns the child lock before kill.
        poll_fn(|cx| {
            assert!(wait.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;

        let (exit, killed) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(wait, child.kill())
        })
        .await
        .expect("kill blocked behind the child waiter");

        assert_eq!(exit.unwrap(), ChildExit::Killed);
        assert_eq!(killed.unwrap(), ChildExit::Killed);
    }

    #[tokio::test]
    async fn kill_while_waiting_for_exit() {
        assert_kill_while_waiting(false).await;
    }

    #[tokio::test]
    async fn kill_while_waiting_for_output() {
        assert_kill_while_waiting(true).await;
    }

    #[tokio::test]
    async fn kill_reports_killed() {
        assert_eq!(spawn_sleep().kill().await.unwrap(), ChildExit::Killed);
    }

    #[tokio::test]
    async fn interrupt_signal_reports_interrupted() {
        assert_eq!(
            spawn_sleep()
                .kill_with_signal(SignalType::Interrupt)
                .await
                .unwrap(),
            ChildExit::Interrupted
        );
    }

    #[tokio::test]
    async fn kill_signal_reports_killed() {
        assert_eq!(
            spawn_sleep()
                .kill_with_signal(SignalType::Kill)
                .await
                .unwrap(),
            ChildExit::Killed
        );
    }

    #[tokio::test]
    async fn terminate_signal_reports_terminated() {
        assert_eq!(
            spawn_sleep()
                .kill_with_signal(SignalType::Terminate)
                .await
                .unwrap(),
            ChildExit::Terminated(15)
        );
    }

    #[tokio::test]
    async fn quit_signal_carries_its_own_number() {
        // Only interrupt and kill have dedicated variants, everything
        // else carries the signal that actually landed
        assert_eq!(
            spawn_sleep()
                .kill_with_signal(SignalType::Quit)
                .await
                .unwrap(),
            ChildExit::Terminated(3)
        );
    }

    #[tokio::test]
    async fn signalling_twice_keeps_the_first_signal() {
        let child = spawn_sleep();

        assert_eq!(
            child.kill_with_signal(SignalType::Interrupt).await.unwrap(),
            ChildExit::Interrupted
        );
        assert_eq!(
            child.kill_with_signal(SignalType::Terminate).await.unwrap(),
            ChildExit::Interrupted
        );
    }

    #[tokio::test]
    async fn killing_an_exited_child_is_not_an_error() {
        let child = SharedChild::new(Command::new("true").spawn().unwrap());

        // Reap it first, so the signal lands on an already dead process
        assert!(child.kill_with_signal(SignalType::Terminate).await.is_ok());
        assert!(child.kill_with_signal(SignalType::Kill).await.is_ok());
    }

    #[tokio::test]
    async fn wraps_a_child_that_was_already_waited_on() {
        let mut child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        child.wait().await.unwrap();

        let child = SharedChild::new(child);

        assert_eq!(child.id(), 0);
        assert!(child.send_signal(SignalType::Terminate).is_ok());

        for exit in [child.wait().await.unwrap(), child.kill().await.unwrap()] {
            let ChildExit::Completed(status) = exit else {
                panic!("expected Completed, got {exit:?}");
            };

            assert_eq!(status.code(), Some(3));
        }
    }

    #[tokio::test]
    async fn clones_share_the_same_child() {
        let child = spawn_sleep();
        let clone = child.clone();

        assert_eq!(child.id(), clone.id());
        assert_eq!(clone.kill().await.unwrap(), ChildExit::Killed);
    }
}

mod wait {
    use super::*;

    #[tokio::test]
    async fn returns_the_completed_status() {
        let child = SharedChild::new(Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap());

        let ChildExit::Completed(status) = child.wait().await.unwrap() else {
            panic!("expected Completed");
        };

        assert_eq!(status.code(), Some(3));
        assert!(!status.success());
    }

    #[tokio::test]
    async fn returns_a_successful_status() {
        let child = SharedChild::new(Command::new("true").spawn().unwrap());

        let ChildExit::Completed(status) = child.wait().await.unwrap() else {
            panic!("expected Completed");
        };

        assert!(status.success());
    }

    #[tokio::test]
    async fn converts_external_signals() {
        for (signal, expected) in [
            ("INT", ChildExit::Interrupted),
            ("KILL", ChildExit::Killed),
            ("TERM", ChildExit::Terminated(15)),
            // Anything that isn't an interrupt or kill keeps its number
            ("QUIT", ChildExit::Terminated(3)),
            ("PIPE", ChildExit::Terminated(13)),
            ("SEGV", ChildExit::Terminated(11)),
        ] {
            // The child signals itself, so no signal is recorded on the
            // shared child and the wait status is the only source
            let child = SharedChild::new(
                Command::new("sh")
                    .args(["-c", &format!("kill -{signal} $$; sleep 30")])
                    .spawn()
                    .unwrap(),
            );

            assert_eq!(child.wait().await.unwrap(), expected, "signal {signal}");
        }
    }

    #[tokio::test]
    async fn is_idempotent_once_the_child_has_exited() {
        let child = SharedChild::new(Command::new("sh").args(["-c", "exit 7"]).spawn().unwrap());

        let first = child.wait().await.unwrap();
        let second = child.wait().await.unwrap();

        assert_eq!(first, second);
        assert!(matches!(first, ChildExit::Completed(status) if status.code() == Some(7)));
    }

    #[tokio::test]
    async fn clones_observe_the_same_exit() {
        let child = SharedChild::new(Command::new("sh").args(["-c", "exit 4"]).spawn().unwrap());
        let clone = child.clone();

        assert_eq!(child.wait().await.unwrap(), clone.wait().await.unwrap());
    }
}

mod wait_with_output {
    use super::*;

    fn spawn_printing(script: &str) -> SharedChild {
        SharedChild::new(
            Command::new("sh")
                .args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn captures_both_pipes_and_the_exit() {
        let output = spawn_printing("printf 'out'; printf 'err' 1>&2")
            .wait_with_output()
            .await
            .unwrap();

        assert!(output.success());
        assert_eq!(output.stdout.as_ref(), b"out");
        assert_eq!(output.stderr.as_ref(), b"err");
    }

    #[tokio::test]
    async fn captures_a_nonzero_exit() {
        let output = spawn_printing("printf 'boom' 1>&2; exit 2")
            .wait_with_output()
            .await
            .unwrap();

        assert!(!output.success());
        assert_eq!(output.code(), Some(2));
        assert_eq!(output.stderr.as_ref(), b"boom");
    }

    #[tokio::test]
    async fn preserves_success_when_child_handles_termination_signal() {
        use tokio::io::AsyncReadExt;

        let child = spawn_printing("trap 'exit 0' TERM; printf ready; while :; do :; done");
        let mut stdout = child.take_stdout().await.unwrap();
        let mut ready = [0; 5];

        stdout.read_exact(&mut ready).await.unwrap();
        assert_eq!(&ready, b"ready");

        assert!(matches!(
            child.kill_with_signal(SignalType::Terminate).await.unwrap(),
            ChildExit::Completed(status) if status.success()
        ));
        assert!(matches!(
            child.wait_with_output().await.unwrap().exit,
            ChildExit::Completed(status) if status.success()
        ));
    }

    #[tokio::test]
    async fn preserves_non_utf8_bytes() {
        let output = spawn_printing(r"printf 'a\377b'")
            .wait_with_output()
            .await
            .unwrap();

        assert_eq!(output.stdout.as_ref(), b"a\xffb");
    }

    #[tokio::test]
    async fn returns_empty_bytes_without_pipes() {
        let child = SharedChild::new(
            Command::new("sh")
                .args(["-c", "printf 'inherited'"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );

        let output = child.wait_with_output().await.unwrap();

        assert!(output.success());
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }

    #[tokio::test]
    async fn closes_stdin_when_it_wasnt_taken() {
        let child = SharedChild::new(
            Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
        );

        let output =
            tokio::time::timeout(std::time::Duration::from_secs(5), child.wait_with_output())
                .await
                .expect("the child is still waiting for input")
                .unwrap();

        assert!(output.success());
    }

    #[tokio::test]
    async fn can_be_signalled_after_exiting_while_its_output_is_read() {
        use std::time::Duration;
        use tokio::time::{sleep, timeout};

        // The background process keeps the pipes open after the shell exits
        let child = spawn_printing("printf 'out'; sleep 5 & exit 7");
        let waiter = child.clone();
        let reading = tokio::spawn(async move { waiter.wait_with_output().await });

        sleep(Duration::from_millis(200)).await;

        // Nothing is left to signal, so this returns how it really ended
        let exit = timeout(
            Duration::from_secs(2),
            child.kill_with_signal(SignalType::Terminate),
        )
        .await
        .expect("waited on the output")
        .unwrap();

        assert!(matches!(exit, ChildExit::Completed(status) if status.code() == Some(7)));
        assert!(!reading.is_finished());

        child.stop_output();

        let output = timeout(Duration::from_secs(2), reading)
            .await
            .expect("the output was never stopped")
            .unwrap()
            .unwrap();

        assert_eq!(output.exit, exit);
        assert_eq!(output.stdout.as_ref(), b"out");
    }

    #[tokio::test]
    async fn returns_empty_bytes_for_pipes_taken_elsewhere() {
        let child = spawn_printing("printf 'out'; printf 'err' 1>&2");

        // Hold the pipe open for the life of the test, as dropping it
        // would close the read end and kill the child with SIGPIPE
        let stdout = child.take_stdout().await;

        assert!(stdout.is_some());

        let output = child.wait_with_output().await.unwrap();

        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr.as_ref(), b"err");
    }

    #[tokio::test]
    async fn converts_external_signals() {
        let output = spawn_printing("printf 'out'; kill -9 $$")
            .wait_with_output()
            .await
            .unwrap();

        assert_eq!(output.exit, ChildExit::Killed);
        assert_eq!(output.code(), None);
        assert_eq!(output.stdout.as_ref(), b"out");
    }

    #[tokio::test]
    async fn waits_for_the_pipes_to_close_not_the_child_to_exit() {
        // The shell exits immediately, but its backgrounded descendant
        // inherited the pipe, so we keep reading until that one is done.
        // Capturing the late write is the point: bounding this wait with
        // a timeout would silently truncate output instead
        let child = spawn_printing("printf 'out'; { sleep 1; printf 'late'; } & exit 0");

        let output = child.wait_with_output().await.unwrap();

        assert_eq!(output.stdout.as_ref(), b"outlate");
    }

    #[tokio::test]
    async fn a_clone_can_be_killed_while_waiting() {
        // This is why the method borrows instead of taking ownership:
        // the signal is sent before the child lock is acquired, so a
        // kill lands even though a waiter may be holding that lock
        let marker = std::env::temp_dir().join(format!(
            "starbase-process-wait-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&marker);

        // `exec` so that the process we signal is the one holding the
        // stdout pipe, otherwise killing the shell orphans its child and
        // the pipe never reaches EOF
        let child = spawn_printing(&format!(
            "printf 'out'; touch '{}'; exec sleep 30",
            marker.display()
        ));
        let waiter = child.clone();

        let handle = tokio::spawn(async move { waiter.wait_with_output().await });

        // Signalling before the child writes would race the output away,
        // so wait for it to tell us it got that far
        for _ in 0..1000 {
            if marker.exists() {
                break;
            }

            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        assert!(marker.exists(), "child never started");

        assert_eq!(
            child.kill_with_signal(SignalType::Terminate).await.unwrap(),
            ChildExit::Terminated(15)
        );

        let output = handle.await.unwrap().unwrap();

        assert_eq!(output.exit, ChildExit::Terminated(15));
        assert_eq!(output.stdout.as_ref(), b"out");

        let _ = std::fs::remove_file(&marker);
    }
}

mod child_exit {
    use super::*;

    #[test]
    fn signal_returns_none_when_completed() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;

        let exit = ChildExit::Completed(ExitStatus::from_raw(0));

        assert_eq!(exit.signal(), None);
    }

    #[test]
    fn signal_returns_the_matching_code() {
        assert_eq!(
            ChildExit::Interrupted.signal(),
            Some(SignalType::Interrupt.get_code())
        );
        assert_eq!(
            ChildExit::Killed.signal(),
            Some(SignalType::Kill.get_code())
        );
    }

    #[test]
    fn signal_returns_the_carried_number_for_terminated() {
        // Not just SignalType::Terminate's code, whatever actually landed
        assert_eq!(ChildExit::Terminated(15).signal(), Some(15));
        assert_eq!(ChildExit::Terminated(3).signal(), Some(3));
        assert_eq!(ChildExit::Terminated(11).signal(), Some(11));
    }
}
