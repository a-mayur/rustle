//! Local test server for manual resume tests and benchmarks.
//!
//! cargo run --release -p rustle-core --example testserver -- <size-bytes> <port> [rate-per-connection]
//!
//! Serves generated content of the given size at any path. Verify a finished
//! download with `--verify <file> <size-bytes>`.

#[path = "../tests/common/server.rs"]
mod server;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--verify") {
        let size = args[2].parse().expect("size");
        server::verify_file(std::path::Path::new(&args[1]), size);
        println!("ok: {} matches", args[1]);
        return;
    }
    let size: u64 = args.first().expect("size in bytes").parse().expect("size");
    let port: u16 = args.get(1).expect("port").parse().expect("port");
    let mut cfg = server::Config::new(size);
    cfg.rate = args.get(2).map(|r| r.parse().expect("rate")).unwrap_or(0);
    let s = server::Server::start(cfg, port);
    println!("serving {size} bytes at {}/file.bin", s.base);
    loop {
        std::thread::park();
    }
}
