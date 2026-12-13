use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};

#[test]
fn preview_ingress_binds_only_ipv4_loopback_and_relays_upgrade_bytes_both_ways() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join(BROWSER_SOCKET);
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(3), async {
                let listener = listen(0).await.unwrap();
                let addr = listener.local_addr().unwrap();
                assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
                let browser = UnixListener::bind(&socket).unwrap();
                let ingress = tokio::spawn(async move { serve(listener, &socket).await });
                let mut client = TcpStream::connect(addr).await.unwrap();
                let (mut gateway, _) = browser.accept().await.unwrap();

                let request = b"GET / HTTP/1.1\r\nHost: id.localhost:19451\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
                client.write_all(request).await.unwrap();
                let mut received = vec![0; request.len()];
                gateway.read_exact(&mut received).await.unwrap();
                assert_eq!(received, request);

                let reply = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
                gateway.write_all(reply).await.unwrap();
                let mut received = vec![0; reply.len()];
                client.read_exact(&mut received).await.unwrap();
                assert_eq!(received, reply);

                let client_frame = [0x82, 0x81, 0x05, 0x06, 0x07, 0x08, 0x00];
                client.write_all(&client_frame).await.unwrap();
                let mut received = [0; 7];
                gateway.read_exact(&mut received).await.unwrap();
                assert_eq!(received, client_frame);
                client.shutdown().await.unwrap();
                assert_eq!(gateway.read(&mut received).await.unwrap(), 0);
                let gateway_frame = [0x82, 0x01, 0x05];
                gateway.write_all(&gateway_frame).await.unwrap();
                let mut received = [0; 3];
                client.read_exact(&mut received).await.unwrap();
                assert_eq!(received, gateway_frame);
                gateway.shutdown().await.unwrap();
                assert_eq!(client.read(&mut received).await.unwrap(), 0);
                ingress.abort();
            })
            .await
            .unwrap();
        });
}

#[test]
fn preview_ingress_rejects_connections_over_its_limit_and_reuses_capacity() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join(BROWSER_SOCKET);
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(5), async {
                let listener = listen(0).await.unwrap();
                let addr = listener.local_addr().unwrap();
                let browser = UnixListener::bind(&socket).unwrap();
                let ingress = tokio::spawn(async move { serve(listener, &socket).await });
                let mut active = Vec::new();
                for _ in 0..CONNECTIONS {
                    let client = TcpStream::connect(addr).await.unwrap();
                    let (gateway, _) = browser.accept().await.unwrap();
                    active.push((client, gateway));
                }
                let mut excess = TcpStream::connect(addr).await.unwrap();
                assert_eq!(excess.read(&mut [0]).await.unwrap(), 0);
                let (mut client, mut gateway) = active.pop().unwrap();
                client.shutdown().await.unwrap();
                gateway.shutdown().await.unwrap();
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(gateway.read(&mut [0]).await.unwrap(), 0);
                let mut next = TcpStream::connect(addr).await.unwrap();
                let (mut approved, _) = browser.accept().await.unwrap();
                approved.write_all(b"ok").await.unwrap();
                let mut accepted = [0; 2];
                next.read_exact(&mut accepted).await.unwrap();
                assert_eq!(&accepted, b"ok");
                ingress.abort();
            })
            .await
            .unwrap();
        });
}
