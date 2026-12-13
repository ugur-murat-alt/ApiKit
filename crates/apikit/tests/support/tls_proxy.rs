//! Test-only native TLS termination fixture shared by realtime and gRPC suites.
//! Native protocol clients use a private loopback bridge; Python/OpenSSL owns
//! certificate/hostname/ALPN verification on the encrypted hop, not APIKit.
use std::{
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub struct TlsProxy {
    child: Child,
    stdout: Option<BufReader<ChildStdout>>,
    pub address: SocketAddr,
}

impl TlsProxy {
    pub fn start(script: &Path, backend: SocketAddr, protocol: &str) -> Self {
        assert!(backend.ip().is_loopback());
        let mut child = Command::new("python3")
            .arg(script)
            .args(["--backend-port", &backend.port().to_string()])
            .args(["--protocol", protocol])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("native Python/OpenSSL fixture must be available for this explicit acceptance");
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, receive) = mpsc::sync_channel(1);
        let reader = thread::spawn(move || {
            let mut line = String::new();
            let result = stdout.read_line(&mut line);
            let _ = send.send((result, line, stdout));
        });
        let Ok((result, line, stdout)) = receive.recv_timeout(Duration::from_secs(20)) else {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            panic!("owned TLS fixture startup exceeded its deadline");
        };
        reader.join().unwrap();
        let mut owned = Self {
            child,
            stdout: Some(stdout),
            address: backend,
        };
        result.expect("TLS fixture must report readiness");
        let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["status"], "ready");
        assert_eq!(ready["alpn"], protocol);
        assert_eq!(ready["certificate_negative_controls"], 3);
        let port = u16::try_from(ready["port"].as_u64().unwrap()).unwrap();
        owned.address = SocketAddr::from(([127, 0, 0, 1], port));
        owned
    }

    pub fn close(mut self) {
        self.child
            .stdin
            .take()
            .unwrap()
            .write_all(b"shutdown\n")
            .unwrap();
        self.wait();
        let mut report = String::new();
        self.stdout
            .as_mut()
            .unwrap()
            .read_line(&mut report)
            .unwrap();
        let report: serde_json::Value = serde_json::from_str(&report).unwrap();
        assert_eq!(report["status"], "passed");
        for side in ["bridge", "proxy"] {
            assert_eq!(report[side]["workers_remaining"], 0);
            assert_eq!(report[side]["sockets_remaining"], 0);
            assert!(report[side]["forwarded_bytes"].as_u64().unwrap() > 0);
        }
        assert!(report["bridge"]["verified_tls_sessions"].as_u64().unwrap() > 0);
        eprintln!("owned verified TLS relay: {report}");
    }

    fn wait(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "TLS fixture cleanup failed: {status}");
                return;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("TLS fixture exceeded its cleanup deadline");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for TlsProxy {
    fn drop(&mut self) {
        // Failure/panic cleanup remains bounded and never changes a failed
        // assertion into acceptance. EOF tells Python to join its owned relays.
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().ok().flatten().is_none() {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
