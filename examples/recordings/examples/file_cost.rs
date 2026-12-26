//! What sending a file costs: this package against Axum with `tower-http`.
//!
//! ```sh
//! cargo run --release -p apikit-recordings --example file_cost
//! ```
//!
//! Each server runs in a process of its own and both take turns, round by round.
//! The client is the same and only throws away what it gets. Prints a line of
//! JSON for each round and kind: bytes or answers in a second, and the processor
//! time of the server.
use apikit::{files::FileReply, prelude::*};
use axum::serve::ListenerExt;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path as FilePath, PathBuf},
    process::{Child, Command, Stdio},
    time::Instant,
};

/// A name, the size of the file, answers for each client, clients.
const KINDS: [(&str, usize, usize, usize); 4] = [
    ("small", 4 * 1024, 5000, 8),
    ("middle", 256 * 1024, 1000, 8),
    ("large", 256 * 1024 * 1024, 4, 1),
    ("large, many", 64 * 1024 * 1024, 2, 16),
];
const ROUNDS: usize = 6;

struct Server {
    process: Child,
    address: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

async fn serve(kind: &str, folder: PathBuf) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("{}", listener.local_addr().unwrap());
    if kind == "hand" {
        let files = tower_http::services::ServeDir::new(folder);
        let router = axum::Router::new().nest_service("/files", files);
        // Without it a small answer waits 40 ms for a confirmation.
        let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
        return axum::serve(listener, router).await.unwrap();
    }
    let file = Endpoint::new(HttpMethod::Get, "/files/{name}", Access::Public, 200)
        .contract(Contract::default().response_file());
    let open = move |Path(size): Path<u64>| {
        let path = folder.join(size.to_string());
        async move { FileReply::open(path).await }
    };
    let running = Api::new("cost").route(file, open).build().await.unwrap();
    let stop = apikit::core::CancellationToken::new();
    let serving = running.serve_listener_with_shutdown(listener, stop);
    serving.await.unwrap();
}

impl Server {
    fn start(program: &FilePath, kind: &str, folder: &FilePath) -> Self {
        let mut process = Command::new(program)
            .args(["serve", kind])
            .arg(folder)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            process,
            address: address.trim().to_owned(),
        }
    }

    /// Hundredths of a second.
    fn processor(&self) -> u64 {
        let path = format!("/proc/{}/stat", self.process.id());
        let stat = std::fs::read_to_string(path).unwrap();
        let fields = stat.rsplit_once(") ").unwrap().1.split(' ');
        let fields: Vec<_> = fields.collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
}

fn client(address: &str, size: usize, answers: usize) {
    let mut stream = TcpStream::connect(address).unwrap();
    let request = format!("GET /files/{size} HTTP/1.1\r\nhost: x\r\n\r\n");
    let mut buffer = vec![0; 1024 * 1024];
    for _ in 0..answers {
        stream.write_all(request.as_bytes()).unwrap();
        let mut filled = 0;
        let mut left = loop {
            let read = stream.read(&mut buffer[filled..]).unwrap();
            assert!(read > 0, "closed");
            filled += read;
            if let Some(end) = buffer[..filled].windows(4).position(|it| it == b"\r\n\r\n") {
                assert!(buffer.starts_with(b"HTTP/1.1 200"));
                break size + end + 4 - filled;
            }
        };
        while left > 0 {
            let read = stream.read(&mut buffer).unwrap();
            assert!(read > 0, "broken off");
            left -= read;
        }
    }
}

#[tokio::main]
async fn main() {
    let arguments: Vec<_> = std::env::args().collect();
    if arguments.get(1).is_some_and(|it| it == "serve") {
        return serve(&arguments[2], PathBuf::from(&arguments[3])).await;
    }
    // Others than this program can take part: NAME=PATH.
    let own = std::env::current_exe().unwrap();
    let mut programs = vec![
        ("hand".to_owned(), own.clone()),
        ("apikit".to_owned(), own.clone()),
    ];
    for other in &arguments[1..] {
        let (name, path) = other.split_once('=').expect("NAME=PATH");
        programs.push((name.to_owned(), PathBuf::from(path)));
    }
    let folder = std::env::temp_dir().join(format!("apikit-file-cost-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    for (_, size, ..) in KINDS {
        std::fs::write(folder.join(size.to_string()), vec![7; size]).unwrap();
    }
    let servers = programs.iter().map(|(name, program)| {
        let kind = if name == "hand" { "hand" } else { "apikit" };
        (name, Server::start(program, kind, &folder))
    });
    let servers: Vec<_> = servers.collect();
    for round in 0..ROUNDS {
        for (kind, size, answers, clients) in KINDS {
            for turn in 0..servers.len() {
                let (name, server) = &servers[(turn + round) % servers.len()];
                let (before, began) = (server.processor(), Instant::now());
                std::thread::scope(|scope| {
                    for _ in 0..clients {
                        scope.spawn(|| client(&server.address, size, answers));
                    }
                });
                let seconds = began.elapsed().as_secs_f64();
                let processor = (server.processor() - before) * 10;
                let load = std::fs::read_to_string("/proc/loadavg").unwrap();
                let load = load.split(' ').next().unwrap();
                let count = (answers * clients) as f64;
                println!(
                    r#"{{"round":{round},"kind":"{kind}","server":"{name}","answers_s":{:.0},"mib_s":{:.0},"processor_ms":{processor},"load":{load}}}"#,
                    count / seconds,
                    count * size as f64 / seconds / 1024.0 / 1024.0,
                );
            }
        }
    }
    drop(servers);
    std::fs::remove_dir_all(folder).unwrap();
}
