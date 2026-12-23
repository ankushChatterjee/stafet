//! The inner half of the Linux sandbox by itself, for this crate's tests:
//! in an install `stafet` is this program.

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (ours, argv) = args.split_at(args.iter().position(|a| a == "--").unwrap() + 1);
    let ports: Vec<u16> = ours.iter().filter_map(|a| a.parse().ok()).collect();
    let code = stafet_runner::isolation::enter(&ports, argv).await.unwrap();
    std::process::exit(code);
}
