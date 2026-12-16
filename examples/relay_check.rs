//! Local-only replacement for the legacy HTTP relay benchmark. No redirects or proxies.
use anyhow::{ensure, Result};
use clap::Parser;
use futures_util::{stream, StreamExt};
use std::{
    net::IpAddr,
    time::{Duration, Instant},
};

#[derive(Parser)]
struct Options {
    url: url::Url,
    #[arg(short = 'c', long, default_value_t = 20)]
    concurrency: usize,
    #[arg(short = 'n', long, default_value_t = 0)]
    requests: usize,
    #[arg(short = 'd', long, default_value_t = 30)]
    duration: u64,
    #[arg(long, default_value_t = 10)]
    timeout: u64,
    #[arg(long, default_value_t = 65536)]
    max_bytes: usize,
    #[arg(long, default_value_t = 1.0)]
    fail_rate: f64,
    #[arg(long, default_value_t = 2000.0)]
    p95_ms: f64,
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Options::parse();
    ensure!(
        args.url.scheme() == "http"
            && args
                .url
                .host_str()
                .and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback())
            && matches!(args.url.path(), "/live.flv" | "/overlay" | "/overlay.html"),
        "expected local StreamCap endpoint"
    );
    ensure!(
        (1..=32).contains(&args.concurrency)
            && args.requests <= 100000
            && (1..=600).contains(&args.duration)
            && (1..=60).contains(&args.timeout)
            && (1..=1048576).contains(&args.max_bytes),
        "invalid limits"
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(args.timeout))
        .build()?;
    let begin = Instant::now();
    let count = if args.requests > 0 {
        args.requests
    } else {
        100000
    };
    let mut results = stream::iter(0..count)
        .take_while(|_| {
            std::future::ready(args.requests > 0 || begin.elapsed().as_secs() < args.duration)
        })
        .map(|_| async {
            let now = Instant::now();
            let result = async {
                let mut response = client
                    .get(args.url.clone())
                    .send()
                    .await?
                    .error_for_status()?;
                let mut bytes = 0;
                while bytes < args.max_bytes {
                    let Some(chunk) = response.chunk().await? else {
                        break;
                    };
                    bytes += chunk.len();
                }
                Ok::<_, reqwest::Error>(bytes.min(args.max_bytes))
            }
            .await;
            (
                result.unwrap_or_default(),
                now.elapsed().as_secs_f64() * 1000.0,
            )
        })
        .buffer_unordered(args.concurrency);
    let mut latencies = vec![];
    let mut failed = 0;
    let mut total = 0;
    while let Some((bytes, elapsed)) = results.next().await {
        if bytes == 0 {
            failed += 1;
        }
        total += bytes;
        latencies.push(elapsed);
    }
    latencies.sort_by(f64::total_cmp);
    let n = latencies.len();
    ensure!(n > 0, "no samples");
    let p95 = latencies[(n * 95).div_ceil(100) - 1];
    let rate = 100.0 * failed as f64 / n as f64;
    println!(
        "requests={n} bytes={total} failures={failed} ({rate:.2}%) p95={p95:.2}ms elapsed={:.3}s",
        begin.elapsed().as_secs_f64()
    );
    ensure!(
        rate <= args.fail_rate && p95 <= args.p95_ms,
        "local relay budget exceeded"
    );
    Ok(())
}
