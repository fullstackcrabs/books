use std::net::SocketAddr;

use app::http::outbound::{ParsedOutboundUrl, pin_to_checked_addrs};
use laravel::foundation::Application;
use laravel::http::client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const UNRESOLVABLE_HOST: &str = "provider.books-pinning.invalid";

async fn serve_once(response: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 4096];
        let _ = socket.read(&mut request).await;
        socket.write_all(response.as_bytes()).await.unwrap();
        let _ = socket.shutdown().await;
    });
    addr
}

fn checked(addr: SocketAddr) -> (String, ParsedOutboundUrl) {
    let url = format!("http://{UNRESOLVABLE_HOST}:{}/", addr.port());
    let parsed = ParsedOutboundUrl {
        normalized: url.clone(),
        host: UNRESOLVABLE_HOST.to_string(),
        port: addr.port(),
        addrs: vec![addr],
    };
    (url, parsed)
}

#[laravel::test]
async fn pinned_requests_connect_to_the_checked_address(_app: Application) -> laravel::Result<()> {
    let addr = serve_once("HTTP/1.1 200 OK\r\ncontent-length: 6\r\nconnection: close\r\n\r\npinned").await;
    let (url, target) = checked(addr);

    let response = pin_to_checked_addrs(client::get(url), &target).await?;

    assert_eq!(response.text(), "pinned");
    Ok(())
}

#[laravel::test]
async fn pinned_requests_do_not_follow_redirects(_app: Application) -> laravel::Result<()> {
    let addr = serve_once(
        "HTTP/1.1 302 Found\r\nlocation: http://169.254.169.254/latest/meta-data\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    )
    .await;
    let (url, target) = checked(addr);

    let response = pin_to_checked_addrs(client::get(url), &target).await?;

    assert_eq!(response.status(), 302);
    Ok(())
}
