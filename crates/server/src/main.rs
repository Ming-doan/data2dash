mod app;

const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:8081";

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let address = std::env::var("D2D_LISTEN_ADDR").unwrap_or_else(|_| DEFAULT_LISTEN_ADDR.into());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app::router()).await
}
