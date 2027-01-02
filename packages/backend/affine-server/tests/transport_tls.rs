use std::sync::Arc;

use redis::ConnectionAddr;
use rustls::{ClientConfig, ClientConnection, NamedGroup, RootCertStore};

#[test]
fn default_client_hello_sends_hybrid_key_share_first() {
  let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
  let provider = rustls::crypto::CryptoProvider::get_default().unwrap().clone();
  let config = ClientConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(RootCertStore::empty())
    .with_no_client_auth();
  let mut client = ClientConnection::new(Arc::new(config), "localhost".try_into().unwrap()).unwrap();
  let mut record = Vec::new();
  client.write_tls(&mut record).unwrap();

  assert_eq!(record[0], 22); // Handshake record.
  assert_eq!(record[5], 1); // ClientHello.
  let mut hello = &record[43..]; // Record and handshake headers, legacy version, and random.
  read_vector(&mut hello, 1); // Session ID.
  read_vector(&mut hello, 2); // Cipher suites.
  read_vector(&mut hello, 1); // Compression methods.
  let mut extensions = read_vector(&mut hello, 2);
  while !extensions.is_empty() {
    let kind = u16::from_be_bytes(extensions[..2].try_into().unwrap());
    extensions = &extensions[2..];
    let mut extension = read_vector(&mut extensions, 2);
    if kind == 51 {
      let shares = read_vector(&mut extension, 2);
      let group = u16::from_be_bytes(shares[..2].try_into().unwrap());
      assert_eq!(NamedGroup::from(group), NamedGroup::X25519MLKEM768);
      return;
    }
  }
  panic!("ClientHello must contain a key share");
}

fn read_vector<'a>(bytes: &mut &'a [u8], length_bytes: usize) -> &'a [u8] {
  let (length, data) = bytes.split_at(length_bytes);
  let length = length
    .iter()
    .fold(0usize, |total, &byte| total * 256 + usize::from(byte));
  let (value, rest) = data.split_at(length);
  *bytes = rest;
  value
}

#[test]
fn redis_url_selects_the_requested_transport() {
  for (url, expected) in [
    (
      "redis://localhost:6379/2",
      ConnectionAddr::Tcp("localhost".into(), 6379),
    ),
    (
      "rediss://localhost:6379/2",
      ConnectionAddr::TcpTls {
        host: "localhost".into(),
        port: 6379,
        insecure: false,
        tls_params: None,
      },
    ),
  ] {
    let client = redis::Client::open(url).unwrap();
    let info = client.get_connection_info();
    assert_eq!(info.addr, expected);
    assert_eq!(info.redis.db, 2);
  }
}
