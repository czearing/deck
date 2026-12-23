use anyhow::Result;
use std::io::Read;

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let res = ureq::get(url).set("User-Agent", "deck/0.1").timeout(std::time::Duration::from_secs(60)).call()?;
    res.into_reader().take(200 << 20).read_to_end(&mut out)?;
    Ok(out)
}
