use anyhow::Result;
use std::io::Read;
use std::sync::OnceLock;

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    // Kept open between requests: greeting a server again for each picture can take longer than the picture.
    static LINE: OnceLock<ureq::Agent> = OnceLock::new();
    let line = LINE.get_or_init(|| ureq::AgentBuilder::new().max_idle_connections_per_host(8).build());
    let res = line.get(url).set("User-Agent", "deck/0.1").timeout(std::time::Duration::from_secs(60)).call()?;
    res.into_reader().take(200 << 20).read_to_end(&mut out)?;
    Ok(out)
}
