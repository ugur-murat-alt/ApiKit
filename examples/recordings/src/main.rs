//! `RECORDINGS_KEY_ADA=... RECORDINGS_KEY_BOB=... recordings FOLDER 127.0.0.1:8080`
//!
//! Then `MEMBER NAME BYTES` in the terminal makes room for a recording and prints where
//! it is to be sent.
#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let folder = arguments.next().ok_or("which folder?")?;
    let address = arguments.next().and_then(|it| it.into_string().ok());
    let running = apikit_recordings::application(folder.into()).build().await;
    let running = running.inspect_err(|error| {
        let part = error.part().unwrap_or("the application");
        eprintln!("{part} cannot start");
    })?;
    let listener =
        tokio::net::TcpListener::bind(address.as_deref().unwrap_or("127.0.0.1:8080")).await?;
    println!("listening on {}", listener.local_addr()?);
    // A thread, because nothing can end a read from the terminal.
    let (state, runtime) = (running.state().clone(), tokio::runtime::Handle::current());
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let words: Vec<_> = line.split_whitespace().collect();
            let (member, name, size) = match words[..] {
                [member, name, size] => (member, name, size.parse().unwrap_or(0)),
                _ => continue,
            };
            match runtime.block_on(apikit_recordings::expect(&state, member, name, size)) {
                Ok(address) => println!("{address}"),
                Err(error) => eprintln!("{}: {}", error.code(), error.detail()),
            }
        }
    });
    let stop = apikit::core::CancellationToken::new();
    let signal = stop.clone();
    tokio::spawn(async move {
        apikit::shutdown_signal().await;
        signal.cancel();
    });
    running.serve_listener_with_shutdown(listener, stop).await?;
    Ok(())
}
