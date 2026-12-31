#![cfg_attr(windows, windows_subsystem = "windows")]

mod add;
mod art;
mod cloud;
mod db;
mod delta;
mod device;
mod emu;
mod full;
mod gpu;
mod guide;
mod history;
mod icons;
mod input;
mod libretro;
mod longshot;
mod look;
mod net;
mod pads;
mod pc;
mod running;
mod saver;
mod saves;
#[cfg(feature = "script")]
mod script;
mod server;
mod setup;
mod sound;
mod speaker;
mod steam;
mod supergrafx;
mod switch;
mod tag;
mod ui;
mod update;
mod versions;
mod web;
mod whole;

use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = db::data_dir();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["known", from] => println!("{} known releases", tag::load_known(&mut db::open(&data)?, Path::new(from))?),
        ["fetch"] => {
            let mut c = db::open(&data)?;
            println!(
                "{} games in the guide",
                guide::renew(&mut c, &data, &|| ())?.map_or("No newer".into(), |n| n.to_string())
            );
            look::fill(&c, || (), |id, found| println!("{id} {}", if found { "found" } else { "nothing" }))?;
        }
        ["pack", to] => println!("{} releases", db::pack(&db::open(&data)?, Path::new(to))?),
        ["boot", how @ ("on" | "off" | "shell")] => device::boot(how)?,
        ["add", ..] => add::main(&data, &args[1..]),
        ["version"] => println!("{}", update::version()),
        ["play", system, core, bios, rom, ref more @ ..] => {
            ui::play::open(&data, system, Path::new(core), Path::new(bios), Path::new(rom), more.contains(&"--window"))?
        }
        ["bench", n] => bench(&data, n.parse()?)?,
        _ => {
            if !running::only(&data) {
                return Ok(());
            }
            if update::begin(&data).unwrap_or(false) {
                return Ok(());
            }
            let home = ui::early(&data)?;
            let icon = Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../assets/deck.png"))?);
            let view = eframe::egui::ViewportBuilder::default()
                .with_title("Deck")
                .with_icon(icon.clone())
                .with_inner_size([1280.0, 720.0]);
            let full = !args.iter().any(|a| a == "--window");
            let view = full::plan(view, full);
            let options = eframe::NativeOptions { viewport: view, ..Default::default() };
            eframe::run_native("deck", options, Box::new(move |cc| {
                if full {
                    full::begin(cc);
                }
                Ok(Box::new(ui::App::new(cc, data, &icon, home)?))
            }))
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
    }
    Ok(())
}

/// Fills an empty library with `n` made-up games built from real titles and tags, then times what the app does.
fn bench(data: &Path, n: u32) -> Result<()> {
    let c = db::open(data)?;
    let have: u32 = c.query_row("SELECT count(*) FROM game WHERE path LIKE 'bench:%'", [], |r| r.get(0))?;
    if have < n {
        let t = Instant::now();
        c.execute(
            "WITH RECURSIVE i(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM i WHERE i<?1-1),
            k AS (SELECT row_number() OVER () - 1 r, * FROM known), m AS (SELECT count(*) m FROM known)
            INSERT INTO game(path,title,sort,system,year,genre,developer,publisher,art,state)
            SELECT 'bench:'||i, name||' '||i, lower(name)||' '||i, system, COALESCE(year,1980+i%40), genre, developer,
            publisher, art, 1 FROM i, m JOIN k ON k.r=i%m",
            [n],
        )?;
        println!("filled {n} in {:.1?}", t.elapsed());
    }
    let mut cat = db::Catalog::default();
    let t = Instant::now();
    let rails = db::home(&c, 1)?;
    println!("home screen           {:.1?} ({} rows)", t.elapsed(), rails.len());
    let q = |text: &str, tags: Vec<(db::Facet, String)>| db::Query { text: text.into(), tags, ..Default::default() };
    for (name, q) in [
        ("everything", q("", vec![])),
        ("everything again", q("", vec![])),
        ("newest", q("", vec![(db::Facet::Sort, db::SORTS[1].into())])),
        ("recently added", q("", vec![(db::Facet::Sort, db::SORTS[2].into())])),
        ("A–Z", q("", vec![(db::Facet::Sort, db::SORTS[3].into())])),
        ("system", q("", vec![(db::Facet::System, "SNES".into())])),
        ("system+genre+decade", q("", vec![
            (db::Facet::System, "SNES".into()),
            (db::Facet::Genre, "Platformer".into()),
            (db::Facet::Decade, "1990s".into()),
        ])),
        ("search 'm'", q("m", vec![])),
        ("search 'mario'", q("mario", vec![])),
        ("search 'super mar wor'", q("super mar wor", vec![])),
    ] {
        let t = Instant::now();
        let ids = cat.list(&c, &q)?;
        println!("{name:<21} {:.1?} ({} games)", t.elapsed(), ids.len());
    }
    let ids = cat.list(&c, &q("", vec![]))?;
    let t = Instant::now();
    let mut worst = std::time::Duration::ZERO;
    for i in 0..1000usize {
        let at = i * 7919 * 97 % ids.len().saturating_sub(30).max(1);
        let t = Instant::now();
        db::games(&c, &ids[at..(at + 30).min(ids.len())])?;
        worst = worst.max(t.elapsed());
    }
    println!("jump to a random page {:.1?} average, {worst:.1?} worst", t.elapsed() / 1000);
    for f in db::Facet::ALL {
        let t = Instant::now();
        let v = db::facet(&c, f)?;
        println!("{:<9} list        {:.1?} ({} values)", f.label(), t.elapsed(), v.len());
    }
    Ok(())
}
