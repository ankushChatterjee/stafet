//! `stafet mcp` without the CLI around it, for the bridge's tests:
//! the board from `STAFET_URL` and `STAFET_TOKEN`.

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let client = stafet_client::Client::from_env().map_err(std::io::Error::other)?;
    stafet_bridge::mcp::serve_stdio(client).await
}
