use super::*;

#[test]
fn requests_round_trip() {
    for request in [
        Request::List,
        Request::Run { action: "wallpapers".into(), args: vec![] },
        Request::Run {
            action: "volume".into(),
            args: vec!["up".into(), "5 %".into(), String::new()],
        },
    ] {
        assert_eq!(Request::decode(&request.encode()).unwrap(), request);
    }
}

#[test]
fn bad_requests_are_rejected() {
    for bytes in [&b""[..], b"run", b"run\0", b"launch\0x", b"\xff"] {
        assert!(Request::decode(bytes).is_err(), "{bytes:?}");
    }
}

#[test]
fn replies_round_trip() {
    for reply in [
        Reply::Ok(String::new()),
        Reply::Ok("a\tb\nc\td\n".into()),
        Reply::Unknown,
        Reply::Error("x".into()),
    ] {
        assert_eq!(Reply::decode(&reply.encode()).unwrap(), reply);
    }
    assert!(Reply::decode(b"maybe\n").is_err());
}

#[test]
fn names_are_safe_in_paths_commands_and_configs() {
    for good in ["wallpapers", "a", "bar-2", "my_shell.dev", &"x".repeat(64)] {
        assert!(is_valid_name(good), "{good}");
    }
    for bad in ["", ".hidden", "-x", "a b", "app:id", "../up", "a/b", "é", &"x".repeat(65)] {
        assert!(!is_valid_name(bad), "{bad}");
    }
}

#[cfg(feature = "server")]
mod server {
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    use calloop::EventLoop;

    use crate::client::{self, run_cli};
    use crate::{IpcError, Reply, Request, Server};

    /// A fresh directory for one test's sockets.
    fn dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shellous-ipc-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// What the test shell saw.
    #[derive(Default)]
    struct Shell {
        ran: Vec<(String, Vec<String>)>,
    }

    /// Answers like a shell with the actions `toggle` and `fail`.
    fn handle(request: Request, shell: &mut Shell) -> Reply {
        match request {
            Request::List => Reply::Ok("toggle\tOpen or close\nfail\tAlways fails\n".into()),
            Request::Run { action, .. } if action == "fail" => Reply::Error("it broke".into()),
            Request::Run { action, .. } if action == "big" => Reply::Ok("x".repeat(4 << 20)),
            Request::Run { action, args } if action == "toggle" => {
                shell.ran.push((action, args));
                Reply::Ok(String::new())
            }
            Request::Run { .. } => Reply::Unknown,
        }
    }

    /// Runs `client` on a thread while the loop serves it; returns its
    /// result and what the shell saw.
    fn with_server<T: Send + 'static>(
        servers: &[PathBuf],
        client: impl FnOnce() -> T + Send + 'static,
    ) -> (T, Shell) {
        let mut event_loop: EventLoop<'static, Shell> = EventLoop::try_new().unwrap();
        let _servers: Vec<Server> = servers
            .iter()
            .map(|path| Server::bind(&event_loop.handle(), path, handle).unwrap())
            .collect();
        let client = thread::spawn(client);
        let mut shell = Shell::default();
        while !client.is_finished() {
            event_loop.dispatch(Some(Duration::from_millis(5)), &mut shell).unwrap();
        }
        (client.join().unwrap(), shell)
    }

    #[test]
    fn a_request_reaches_the_shell_and_the_reply_comes_back() {
        let dir = dir("roundtrip");
        let path = dir.join("bar.sock");
        let client_path = path.clone();
        let (replies, shell) = with_server(std::slice::from_ref(&path), move || {
            let run = Request::Run { action: "toggle".into(), args: vec!["now".into()] };
            [
                client::request(&client_path, &run).unwrap(),
                client::request(
                    &client_path,
                    &Request::Run { action: "nope".into(), args: vec![] },
                )
                .unwrap(),
                client::request(&client_path, &Request::List).unwrap(),
            ]
        });
        assert_eq!(replies[0], Reply::Ok(String::new()));
        assert_eq!(replies[1], Reply::Unknown);
        assert!(matches!(&replies[2], Reply::Ok(body) if body.starts_with("toggle\t")));
        assert_eq!(shell.ran, [("toggle".to_owned(), vec!["now".to_owned()])]);
        assert!(!path.exists(), "the socket file goes with the server");
    }

    #[test]
    fn a_second_shell_with_the_same_id_is_refused_and_a_dead_ones_socket_is_replaced() {
        let dir = dir("taken");
        let path = dir.join("bar.sock");
        let event_loop: EventLoop<'static, Shell> = EventLoop::try_new().unwrap();
        let first = Server::bind(&event_loop.handle(), &path, handle).unwrap();
        let second = Server::bind(&event_loop.handle(), &path, handle);
        assert!(matches!(second, Err(IpcError::Taken(id)) if id == "bar"));

        drop(first);
        assert!(!path.exists());

        // A shell that died leaves its socket file behind, nobody listening.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        assert!(Server::bind(&event_loop.handle(), &path, handle).is_ok());
    }

    #[test]
    fn a_client_that_never_reads_does_not_hold_up_the_shell() {
        use std::io::Write;
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;
        use std::time::Instant;

        let dir = dir("stuck");
        let path = dir.join("bar.sock");
        let client_path = path.clone();
        let ((), _) = with_server(&[path], move || {
            // Asks for 4 MB, far more than the socket buffers, and never reads.
            let mut stuck = UnixStream::connect(&client_path).unwrap();
            stuck.write_all(&Request::Run { action: "big".into(), args: vec![] }.encode()).unwrap();
            stuck.shutdown(Shutdown::Write).unwrap();
            thread::sleep(Duration::from_millis(50));

            let start = Instant::now();
            for _ in 0..5 {
                assert_eq!(
                    client::request(&client_path, &Request::List).unwrap(),
                    Reply::Ok("toggle\tOpen or close\nfail\tAlways fails\n".into())
                );
            }
            assert!(
                start.elapsed() < Duration::from_millis(100),
                "answered in {:?}",
                start.elapsed()
            );
            drop(stuck);
        });
    }

    #[test]
    fn cli_runs_an_action_in_every_shell_that_has_it() {
        let dir = dir("cli");
        let sockets = [dir.join("bar.sock"), dir.join("dock.sock")];
        // A dead shell's socket: skipped without a word.
        std::fs::create_dir_all(&dir).unwrap();
        drop(std::os::unix::net::UnixListener::bind(dir.join("dead.sock")).unwrap());

        let cli_dir = dir.clone();
        let (results, shell) = with_server(&sockets, move || {
            let run = |args: &[&str]| {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let args = args.iter().map(|a| a.to_string()).collect();
                let code = run_cli(Ok(cli_dir.clone()), args, &mut out, &mut err);
                (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
            };
            [
                run(&["msg", "toggle", "x"]),
                run(&["msg", "-i", "dock", "toggle"]),
                run(&["msg", "nope"]),
                run(&["msg", "-i", "ghost", "toggle"]),
                run(&["msg", "fail"]),
                run(&["list"]),
                run(&["msg"]),
                run(&["frobnicate"]),
            ]
        });
        assert_eq!(results[0].0, 0, "{results:?}");
        assert_eq!(results[1].0, 0);
        assert_eq!(shell.ran.len(), 3, "both shells, then dock only");
        assert_eq!(
            (results[2].0, results[2].2.contains("no running shell offers action 'nope'")),
            (1, true)
        );
        assert_eq!(
            (results[3].0, results[3].2.contains("no running shell with app id 'ghost'")),
            (1, true)
        );
        assert_eq!((results[4].0, results[4].2.contains("bar: it broke")), (1, true));
        assert_eq!(results[5].0, 0);
        assert!(results[5].1.starts_with("bar\n  toggle"), "{}", results[5].1);
        assert!(results[5].1.contains("dock\n"));
        assert!(!results[5].1.contains("dead"));
        assert_eq!((results[6].0, results[7].0), (2, 2), "usage errors");
    }
}
