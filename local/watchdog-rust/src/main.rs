//! Public-endpoint watchdog for the frp tunnel.
//!
//! Polls the public HTTPS URL and alerts when the endpoint stops responding,
//! or when the TLS certificate is about to expire. Dependency-free apart from
//! rustls (TLS), rustls-native-certs (trust store) and x509-parser (expiry).
//!
//! Environment:
//!   OBV_WATCH_URL         URL to poll (default https://algo.4digitalcenter.cloud/health)
//!   OBV_WATCH_INTERVAL    seconds between probes (default 60)
//!   OBV_WATCH_THRESHOLD   consecutive failures before alerting (default 3)
//!   OBV_WATCH_CERT_DAYS   warn when the cert expires within N days (default 14)
//!   OBV_ALERT_WEBHOOK     optional webhook URL (DingTalk / WeCom / generic JSON)
//!   OBV_WATCH_TIMEOUT     per-probe timeout seconds (default 15)

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

struct Target {
    host: String,
    port: u16,
    path: String,
}

struct Config {
    target: Target,
    interval: u64,
    threshold: u32,
    cert_days: i64,
    timeout: Duration,
    webhook: Option<Target>,
    tls: Arc<ClientConfig>,
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn parse_url(url: &str) -> Result<Target, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("only https URLs are supported: {url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>().map_err(|_| format!("bad port in {url}"))?,
        ),
        None => (authority.to_string(), 443),
    };
    if host.is_empty() {
        return Err(format!("missing host in {url}"));
    }
    Ok(Target {
        host,
        port,
        path: path.to_string(),
    })
}

fn tls_config() -> Result<Arc<ClientConfig>, String> {
    // Install the ring crypto provider once.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        roots
            .add(cert)
            .map_err(|error| format!("bad root certificate: {error}"))?;
    }
    if roots.is_empty() {
        return Err("no trusted root certificates found".into());
    }
    Ok(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

/// Perform one HTTPS request. Returns the status code, and the peer
/// certificate expiry (unix seconds) when the certificate could be parsed.
fn https_request(
    config: &Arc<ClientConfig>,
    target: &Target,
    timeout: Duration,
    method: &str,
    body: Option<&[u8]>,
) -> Result<(u16, Option<i64>), String> {
    let address = format!("{}:{}", target.host, target.port);
    let socket_addresses: Vec<_> = address
        .to_socket_addrs()
        .map_err(|error| format!("resolve {address}: {error}"))?
        .collect();
    let socket_address = socket_addresses
        .first()
        .ok_or_else(|| format!("no address for {address}"))?;

    let tcp = TcpStream::connect_timeout(socket_address, timeout)
        .map_err(|error| format!("connect {address}: {error}"))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();

    // 传入 owned String，得到 ServerName<'static>，避免借用逃逸
    let server_name = ServerName::try_from(target.host.clone())
        .map_err(|error| format!("bad server name: {error}"))?;
    let connection = ClientConnection::new(config.clone(), server_name)
        .map_err(|error| format!("tls init: {error}"))?;
    let mut stream = StreamOwned::new(connection, tcp);

    let payload = body.unwrap_or(&[]);
    let request = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: obv-tunnel-watch/1.0\r\nAccept: */*\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        target.path,
        target.host,
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("write request: {error}"))?;
    if !payload.is_empty() {
        stream
            .write_all(payload)
            .map_err(|error| format!("write body: {error}"))?;
    }
    stream
        .flush()
        .map_err(|error| format!("flush request: {error}"))?;

    let mut response = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                response.extend_from_slice(&buffer[..read]);
                if response.len() > 16 * 1024 {
                    break;
                }
            }
            Err(error) => return Err(format!("read response: {error}")),
        }
    }

    let expiry = stream
        .conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .and_then(|cert| x509_parser::parse_x509_certificate(cert.as_ref()).ok())
        .map(|(_, parsed)| parsed.tbs_certificate.validity.not_after.timestamp());

    let text = String::from_utf8_lossy(&response);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP response".to_string())?;
    Ok((status, expiry))
}

fn probe(config: &Arc<ClientConfig>, target: &Target, timeout: Duration) -> Result<(u16, Option<i64>), String> {
    https_request(config, target, timeout, "GET", None)
}

fn send_alert(config: &Config, message: &str) {
    println!("{} ALERT: {}", timestamp(), message);
    let Some(webhook) = &config.webhook else {
        return;
    };
    let escaped = message.replace('\\', "\\\\").replace('"', "\\\"");
    let body = format!(
        "{{\"msgtype\":\"text\",\"text\":{{\"content\":\"{escaped}\"}}}}"
    );
    match https_request(&config.tls, webhook, config.timeout, "POST", Some(body.as_bytes())) {
        Ok((status, _)) => println!("{} webhook responded {status}", timestamp()),
        Err(error) => println!("{} webhook delivery failed: {error}", timestamp()),
    }
}

/// Minimal ISO-8601 UTC formatter (avoids a chrono dependency).
fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let time_of_day = seconds.rem_euclid(86_400);
    let (hour, minute, second) = (
        time_of_day / 3_600,
        (time_of_day % 3_600) / 60,
        time_of_day % 60,
    );

    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn main() -> Result<(), String> {
    let url = env_or("OBV_WATCH_URL", "https://algo.4digitalcenter.cloud/health");
    let webhook = std::env::var("OBV_ALERT_WEBHOOK").ok().filter(|v| !v.trim().is_empty());

    let config = Config {
        target: parse_url(&url)?,
        interval: env_or("OBV_WATCH_INTERVAL", "60")
            .parse()
            .map_err(|_| "OBV_WATCH_INTERVAL must be an integer".to_string())?,
        threshold: env_or("OBV_WATCH_THRESHOLD", "3")
            .parse()
            .map_err(|_| "OBV_WATCH_THRESHOLD must be an integer".to_string())?,
        cert_days: env_or("OBV_WATCH_CERT_DAYS", "14")
            .parse()
            .map_err(|_| "OBV_WATCH_CERT_DAYS must be an integer".to_string())?,
        timeout: Duration::from_secs(
            env_or("OBV_WATCH_TIMEOUT", "15")
                .parse()
                .map_err(|_| "OBV_WATCH_TIMEOUT must be an integer".to_string())?,
        ),
        webhook: webhook.as_deref().map(parse_url).transpose()?,
        tls: tls_config()?,
    };

    println!(
        "{} watchdog start url={} interval={}s threshold={}",
        timestamp(),
        url,
        config.interval,
        config.threshold
    );

    let mut failures: u32 = 0;
    let mut alerting = false;
    let mut last_cert_days: Option<i64> = None;

    loop {
        match probe(&config.tls, &config.target, config.timeout) {
            Ok((status, expiry)) => {
                if status != 200 {
                    failures += 1;
                    println!(
                        "{} probe failed ({}/{}): unexpected status {}",
                        timestamp(),
                        failures,
                        config.threshold,
                        status
                    );
                } else {
                    if alerting {
                        send_alert(&config, &format!("HDM API recovered: {url}"));
                        alerting = false;
                    }
                    failures = 0;
                }

                if let Some(expires_at) = expiry {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|value| value.as_secs() as i64)
                        .unwrap_or(0);
                    let days = (expires_at - now).div_euclid(86_400);
                    if last_cert_days != Some(days) {
                        println!("{} certificate expires in {} day(s)", timestamp(), days);
                        last_cert_days = Some(days);
                    }
                    if days <= config.cert_days {
                        send_alert(
                            &config,
                            &format!("HDM TLS certificate expires in {days} day(s): {url}"),
                        );
                    }
                }
            }
            Err(error) => {
                failures += 1;
                println!(
                    "{} probe failed ({}/{}): {}",
                    timestamp(),
                    failures,
                    config.threshold,
                    error
                );
            }
        }

        if failures >= config.threshold && !alerting {
            send_alert(
                &config,
                &format!("HDM API DOWN: {url} ({failures} consecutive failures)"),
            );
            alerting = true;
        }

        std::thread::sleep(Duration::from_secs(config.interval));
    }
}