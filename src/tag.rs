//! Finds games on disk and tags them. A scan lists files at once under their file names; tagging then works through the
//! untagged ones by content hash, so it can stop anywhere and carry on next time.
use crate::db::sort_key;
use crate::delta::{self, Old, Summed, Take};
use crate::server::{self, Fail, Offer, Server};
use crate::{cloud, guide, pc, switch, versions, whole};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

pub struct System {
    pub id: &'static str,
    pub name: &'static str,
    exts: Names,
    /// What else its folder may be called, for files several systems share.
    folders: Names,
    /// Its folder at thumbnails.libretro.com.
    pub art: &'static str,
    /// What LaunchBox calls it.
    pub listed: Names,
    /// What Backloggd calls it.
    pub slug: &'static str,
}

type Names = &'static [&'static str];

#[allow(clippy::too_many_arguments)]
const fn sys(
    id: &'static str,
    name: &'static str,
    exts: Names,
    folders: Names,
    art: &'static str,
    listed: Names,
    slug: &'static str,
) -> System {
    System { id, name, exts, folders, art, listed, slug }
}

pub const SYSTEMS: &[System] = &[
    sys("A26", "Atari 2600", &["a26", "zip", "7z"], &[], "Atari - 2600", &["Atari 2600"], "atari2600"),
    sys("A52", "Atari 5200", &["a52", "zip", "7z"], &[], "Atari - 5200", &["Atari 5200"], "atari5200"),
    sys("A78", "Atari 7800", &["a78", "zip", "7z"], &[], "Atari - 7800", &["Atari 7800"], "atari7800"),
    sys("A800", "Atari 8-bit", &["atr", "xex", "atx", "zip", "7z"], &["atari800", "atarixl"], "Atari - 8-bit Family", &["Atari 800", "Atari XEGS"], "atari8bit"),
    sys("JAG", "Atari Jaguar", &["j64", "jag", "zip", "7z"], &["jaguar"], "Atari - Jaguar", &["Atari Jaguar"], "jaguar"),
    sys("LYNX", "Atari Lynx", &["lnx", "zip", "7z"], &[], "Atari - Lynx", &["Atari Lynx"], "lynx"),
    sys("ST", "Atari ST", &["st", "stx", "msa", "zip", "7z"], &[], "Atari - ST", &["Atari ST"], "atari-st"),
    sys("GB", "Game Boy", &["gb", "zip", "7z"], &[], "Nintendo - Game Boy", &["Nintendo Game Boy"], "gb"),
    sys("GBA", "Game Boy Advance", &["gba", "zip", "7z"], &[], "Nintendo - Game Boy Advance", &["Nintendo Game Boy Advance"], "gba"),
    sys("GBC", "Game Boy Color", &["gbc", "zip", "7z"], &[], "Nintendo - Game Boy Color", &["Nintendo Game Boy Color"], "gbc"),
    sys("GEN", "Genesis", &["md", "gen", "smd", "zip", "7z"], &["megadrive"], "Sega - Mega Drive - Genesis", &["Sega Genesis"], "genesis-slash-megadrive"),
    sys("GW", "Game & Watch", &["mgw", "zip", "7z"], &["gameandwatch"], "Handheld Electronic Game", &["Nintendo Game & Watch"], "g-and-w"),
    sys("NES", "NES", &["nes", "unf", "unif", "zip", "7z"], &["famicom"], "Nintendo - Nintendo Entertainment System", &["Nintendo Entertainment System"], "nes"),
    sys("FDS", "Famicom Disk System", &["fds", "zip", "7z"], &[], "Nintendo - Family Computer Disk System", &["Nintendo Famicom Disk System"], "fds"),
    sys("PCE", "TurboGrafx-16", &["pce", "zip", "7z"], &["pcengine"], "NEC - PC Engine - TurboGrafx 16", &["NEC TurboGrafx-16"], "turbografx16--1"),
    sys("PCECD", "TurboGrafx-CD", &["chd", "cue", "m3u"], &["pcenginecd", "tgcd"], "NEC - PC Engine CD - TurboGrafx-CD", &["NEC TurboGrafx-CD"], "turbografx-16-slash-pc-engine-cd"),
    sys("SGX", "SuperGrafx", &["sgx", "zip", "7z"], &[], "NEC - PC Engine SuperGrafx", &["PC Engine SuperGrafx"], "supergrafx"),
    sys("PCFX", "PC-FX", &["chd", "cue", "m3u"], &[], "NEC - PC-FX", &["NEC PC-FX"], "pc-fx"),
    sys("SNES", "Super Nintendo", &["sfc", "smc", "zip", "7z"], &["superfamicom", "sfc"], "Nintendo - Super Nintendo Entertainment System", &["Super Nintendo Entertainment System"], "snes"),
    sys("SMS", "Master System", &["sms", "zip", "7z"], &[], "Sega - Master System - Mark III", &["Sega Master System"], "sms"),
    sys("GG", "Game Gear", &["gg", "zip", "7z"], &[], "Sega - Game Gear", &["Sega Game Gear"], "gamegear"),
    sys("SG", "SG-1000", &["sg", "zip", "7z"], &[], "Sega - SG-1000", &["Sega SG-1000", "Sega SC-3000"], "sg1000"),
    sys("32X", "Sega 32X", &["32x", "zip", "7z"], &[], "Sega - 32X", &["Sega 32X"], "sega32"),
    sys("SCD", "Sega CD", &["chd", "cue", "m3u"], &["megacd"], "Sega - Mega-CD - Sega CD", &["Sega CD"], "segacd"),
    sys("N64", "Nintendo 64", &["n64", "z64", "v64", "zip", "7z"], &[], "Nintendo - Nintendo 64", &["Nintendo 64"], "n64"),
    sys("VB", "Virtual Boy", &["vb", "vboy", "zip", "7z"], &[], "Nintendo - Virtual Boy", &["Nintendo Virtual Boy"], "virtualboy"),
    sys("PKMN", "Pokémon Mini", &["min", "zip", "7z"], &["pokemonmini"], "Nintendo - Pokemon Mini", &["Nintendo Pokemon Mini"], "pokemon-mini"),
    sys("NDS", "Nintendo DS", &["nds"], &[], "Nintendo - Nintendo DS", &["Nintendo DS"], "nds"),
    sys("3DS", "Nintendo 3DS", &["3ds", "cci", "cxi"], &[], "Nintendo - Nintendo 3DS", &["Nintendo 3DS"], "3ds"),
    sys("GC", "GameCube", &["gcm", "rvz", "gcz", "ciso", "iso"], &["ngc"], "Nintendo - GameCube", &["Nintendo GameCube"], "ngc"),
    sys("WII", "Wii", &["wbfs", "rvz", "gcz", "ciso", "iso"], &[], "Nintendo - Wii", &["Nintendo Wii"], "wii"),
    sys("WIIU", "Wii U", &["wua", "wud", "wux"], &[], "Nintendo - Wii U", &["Nintendo Wii U"], "wiiu"),
    sys("SWITCH", "Switch", &["nsp", "xci"], &[], "", &["Nintendo Switch"], "switch"),
    sys("SWITCH2", "Switch 2", &["nsp", "xci", "nup"], &["ns2", "nsw2"], "", &["Nintendo Switch 2"], "switch-2"),
    sys("PS1", "PlayStation", &["chd", "cue", "m3u", "pbp", "iso"], &["psx", "ps", "playstation1"], "Sony - PlayStation", &["Sony Playstation"], "ps"),
    sys("PS2", "PlayStation 2", &["chd", "cso", "iso", "cue"], &[], "Sony - PlayStation 2", &["Sony Playstation 2"], "ps2"),
    sys("PS3", "PlayStation 3", &["iso"], &[], "Sony - PlayStation 3", &["Sony Playstation 3"], "ps3"),
    sys("PSP", "PSP", &["iso", "cso", "pbp", "chd"], &["playstationportable"], "Sony - PlayStation Portable", &["Sony PSP", "Sony PSP Minis"], "psp"),
    sys("DC", "Dreamcast", &["gdi", "cdi", "chd", "cue", "m3u"], &[], "Sega - Dreamcast", &["Sega Dreamcast"], "dc"),
    sys("SAT", "Saturn", &["chd", "cue", "m3u", "iso"], &[], "Sega - Saturn", &["Sega Saturn"], "saturn"),
    sys("XBOX", "Xbox", &["iso", "xiso"], &["originalxbox"], "Microsoft - Xbox", &["Microsoft Xbox"], "xbox"),
    sys("X360", "Xbox 360", &["iso", "zar"], &[], "Microsoft - Xbox 360", &["Microsoft Xbox 360"], "xbox360"),
    sys("ARC", "Arcade", &["zip", "7z"], &["mame", "fbneo", "fba", "cps1", "cps2", "cps3"], "FBNeo - Arcade Games", &["Arcade"], "arcade"),
    sys("NEOGEO", "Neo Geo", &["zip", "7z"], &[], "FBNeo - Arcade Games", &["SNK Neo Geo MVS", "SNK Neo Geo AES"], "neogeoaes"),
    sys("NGCD", "Neo Geo CD", &["chd", "cue", "m3u"], &[], "SNK - Neo Geo CD", &["SNK Neo Geo CD"], "neo-geo-cd"),
    sys("NGP", "Neo Geo Pocket", &["ngp", "zip", "7z"], &[], "SNK - Neo Geo Pocket", &["SNK Neo Geo Pocket"], "neo-geo-pocket"),
    sys("NGPC", "Neo Geo Pocket Color", &["ngc", "ngpc", "zip", "7z"], &[], "SNK - Neo Geo Pocket Color", &["SNK Neo Geo Pocket Color"], "neo-geo-pocket-color"),
    sys("WS", "WonderSwan", &["ws", "zip", "7z"], &[], "Bandai - WonderSwan", &["WonderSwan"], "wonderswan"),
    sys("WSC", "WonderSwan Color", &["wsc", "zip", "7z"], &[], "Bandai - WonderSwan Color", &["WonderSwan Color"], "wonderswan-color"),
    sys("3DO", "3DO", &["chd", "cue", "iso"], &[], "The 3DO Company - 3DO", &["3DO Interactive Multiplayer"], "3do"),
    sys("CDI", "CD-i", &["chd"], &[], "Philips - CD-i", &["Philips CD-i"], "philips-cd-i"),
    sys("COL", "ColecoVision", &["col", "zip", "7z"], &["coleco"], "Coleco - ColecoVision", &["ColecoVision"], "colecovision"),
    sys("O2", "Odyssey 2", &["o2", "zip", "7z"], &["odyssey2", "videopac"], "Magnavox - Odyssey2", &["Magnavox Odyssey 2"], "odyssey-2-slash-videopac-g7000"),
    sys("INTV", "Intellivision", &["int", "zip", "7z"], &[], "Mattel - Intellivision", &["Mattel Intellivision"], "intellivision"),
    sys("VEC", "Vectrex", &["vec", "zip", "7z"], &[], "GCE - Vectrex", &["GCE Vectrex"], "vectrex"),
    sys("SV", "Supervision", &["sv", "zip", "7z"], &[], "Watara - Supervision", &["Watara Supervision"], "watara-slash-quickshot-supervision"),
    sys("C64", "Commodore 64", &["d64", "t64", "crt", "prg", "g64", "zip", "7z"], &[], "Commodore - 64", &["Commodore 64"], "c64"),
    sys("AMI", "Amiga", &["adf", "ipf", "lha", "hdf", "zip", "7z"], &[], "Commodore - Amiga", &["Commodore Amiga"], "amiga"),
    sys("ZX", "ZX Spectrum", &["tzx", "z80", "sna", "zip", "7z"], &["spectrum"], "Sinclair - ZX Spectrum", &["Sinclair ZX Spectrum"], "zxs"),
    sys("CPC", "Amstrad CPC", &["dsk", "cdt", "zip", "7z"], &[], "Amstrad - CPC", &["Amstrad CPC", "Amstrad GX4000"], "acpc"),
    sys("MSX", "MSX", &["mx1", "mx2", "dsk", "zip", "7z"], &["msx1", "msx2"], "Microsoft - MSX", &["Microsoft MSX", "Microsoft MSX2", "Microsoft MSX2+"], "msx"),
    sys("X68", "X68000", &["xdf", "hdm", "dim", "zip", "7z"], &[], "Sharp - X68000", &["Sharp X68000"], "sharp-x68000"),
    sys("PC98", "PC-98", &["hdi", "fdi", "d98", "zip", "7z"], &["pc9801"], "NEC - PC-98", &["NEC PC-9801"], "pc-9800-series"),
    sys("PC88", "PC-88", &["d88", "zip", "7z"], &["pc8801"], "NEC - PC-88", &["NEC PC-8801"], "pc-8800-series"),
    sys("DOS", "MS-DOS", &["dosz", "zip", "7z"], &["pcdos"], "DOS", &["MS-DOS"], "dos"),
    // Programs, which `pc` finds.
    sys(crate::pc::ID, "PC", &[], &["windows", "pcgames", "ports", "pcports", "recomps", "recompiled"], "", &["Windows"], "win"),
];

impl System {
    /// Whether its games can have this ending.
    pub fn reads(&self, ext: &str) -> bool {
        self.exts.contains(&ext)
    }

    /// Whether a folder is named after this system.
    pub fn owns(&self, folder: &str) -> bool {
        let bare = |s: &str| {
            let s: String = s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
            let maker = ["sony", "nintendo", "sega", "microsoft", "nec", "snk", "atari", "commodore"];
            // A maker's name alone says nothing.
            let rest = maker
                .iter()
                .find_map(|m| s.strip_prefix(m))
                .filter(|r| r.len() > 1 && !r.chars().all(|c| c.is_ascii_digit()));
            rest.map(str::to_string).unwrap_or(s)
        };
        let name = bare(folder);
        let all = [self.id, self.name, self.art]
            .into_iter()
            .chain(self.folders.iter().copied())
            .chain(self.listed.iter().copied());
        !name.is_empty() && all.map(bare).any(|n| n == name)
    }
}

/// The system a file is for: by its ending if only one uses that, or else by the nearest folder named after one.
fn system_of(path: &Path, by_ext: &HashMap<&str, Vec<&'static System>>) -> Option<&'static System> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    let all = by_ext.get(ext.as_str())?;
    if let [only] = all[..] {
        return Some(only);
    }
    // Both Switches use the same endings: it's the first unless its folder or "(Switch 2)" in its name says otherwise.
    if let Some(first) = all.iter().copied().find(|s| s.id == "SWITCH") {
        let second = all.iter().copied().find(|s| s.id == "SWITCH2")?;
        let marked = path.file_stem()?.to_str()?.split(['(', '[']).skip(1).any(|p| second.owns(p.split([')', ']']).next().unwrap_or("")));
        let folder = || path.ancestors().skip(1).filter_map(|d| d.file_name()?.to_str()).find_map(|d| all.iter().copied().find(|s| s.owns(d)));
        return if marked { Some(second) } else { folder().or(Some(first)) };
    }
    path.ancestors()
        .skip(1)
        .find_map(|dir| {
            let name = dir.file_name()?.to_str()?;
            all.iter().copied().find(|s| s.owns(name))
        })
        .filter(|s| !arcade(s.id) || !path.file_stem().and_then(|n| n.to_str()).is_some_and(|n| BOARDS.contains(&n)))
}

fn endings() -> &'static HashMap<&'static str, Vec<&'static System>> {
    static ALL: std::sync::OnceLock<HashMap<&str, Vec<&System>>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: HashMap<&str, Vec<&'static System>> = HashMap::new();
        SYSTEMS.iter().for_each(|s| s.exts.iter().for_each(|e| all.entry(e).or_default().push(s)));
        all
    })
}

/// What a folder's own game is for, if this device can tell what to do with it.
pub fn system_in(run: &Path) -> Option<&'static str> {
    if pc::runs(run) { Some(pc::ID) } else { system_of(run, endings()).map(|s| s.id) }
}

/// What to call a folder's own game. A program's folder is told apart from other versions of the game as any port is.
fn name_in(data: &Path, run: &str, system: &str) -> (String, Option<String>) {
    if let Some(way) = whole::of(Path::new(run)).and_then(|d| whole::way(&d)).filter(|w| w.recomp.is_none()) {
        return (split_name(&way.game).0, Some(way.edition().into()));
    }
    if system == pc::ID {
        let pc::Name { title, edition, .. } = pc::name(data, run);
        return (title, edition);
    }
    split_name(whole::of(Path::new(run)).as_deref().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or(run))
}

/// Arcade boards' own files, which sit beside the games that need them.
const BOARDS: &[&str] = &[
    "acpsx", "airlbios", "ar_bios", "atpsx", "awbios", "bctvidbs", "bubsys", "cchip", "chihiro", "cpzn1", "cpzn2",
    "crysbios", "cvs", "decocass", "f355bios", "f355dlx", "galgbios", "gp_110", "gq863", "hikaru", "hng64",
    "hod2bios", "isgsm", "itech3", "konamigv", "konamigx", "lindbios", "macsbios", "maxaflex", "megaplay", "megatech",
    "midssio", "mie", "namcoc69", "namcoc70", "namcoc75", "naomi", "naomi2", "naomigd", "neogeo", "nss", "pgm",
    "playch10", "psarc95", "psar", "qsound", "qsound_hle", "segasp", "sfcbox", "sgypbios", "skns", "stvbios",
    "sys573", "sys246", "sys256", "taitofx1", "taitogn", "taitotz", "tps", "triforce", "vspsx", "ym2608",
];

/// The files a disc's index names, which have to stay beside it.
fn parts(path: &Path) -> Vec<PathBuf> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let (Some(dir), "cue" | "gdi" | "m3u") = (path.parent(), ext.as_str()) else { return vec![] };
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.lines().map(str::trim) {
        let name = match ext.as_str() {
            "m3u" => Some(line).filter(|l| !l.starts_with('#')),
            "cue" if !line.starts_with("FILE ") => None,
            _ if line.contains('"') => line.split('"').nth(1),
            "cue" => line.split_whitespace().nth(1),
            _ => line.split_whitespace().nth(4),
        };
        // Only names: an index can't reach outside its folder.
        let Some(name) = name.filter(|n| !n.is_empty() && !n.contains(['/', '\\', ':']) && *n != "..") else { continue };
        let part = dir.join(name);
        if part.is_file() && !out.contains(&part) && part != path {
            if ext == "m3u" {
                out.extend(parts(&part));
            }
            out.push(part);
        }
    }
    out
}

fn ext(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// A disc after the first, which is reached from that one.
fn later_disc(name: &str) -> bool {
    let low = name.to_lowercase();
    ["(disc ", "(disk ", "(cd "].iter().filter_map(|m| low.split_once(m)).any(|(_, n)| !n.starts_with(['1', 'a']))
}

/// How the thumbnail server spells a release's name.
pub fn art_name(name: &str) -> String {
    name.replace(['&', '*', '/', ':', '`', '<', '>', '?', '\\', '|', '"'], "_")
}

/// A system's name for people.
pub fn named(id: &str) -> &str {
    if id == "STEAM" {
        return "Steam";
    }
    system(id).map_or(id, |s| s.name)
}

/// The year each system came out anywhere, newest first. PC is still going, so it's near the top.
const YEARS: &[(u16, &[&str])] = &[
    (2025, &["SWITCH2"]),
    (2021, &["PC"]),
    (2017, &["SWITCH"]),
    (2012, &["WIIU"]),
    (2011, &["3DS"]),
    (2006, &["WII", "PS3"]),
    (2005, &["X360"]),
    (2004, &["PSP", "NDS"]),
    (2001, &["PKMN", "XBOX", "GC", "GBA"]),
    (2000, &["WSC", "PS2"]),
    (1999, &["NGPC", "WS"]),
    (1998, &["DC", "NGP", "GBC"]),
    (1996, &["N64"]),
    (1995, &["VB"]),
    (1994, &["PCFX", "PS1", "SAT", "32X", "NGCD"]),
    (1993, &["JAG", "3DO"]),
    (1992, &["SV"]),
    (1991, &["SCD", "CDI"]),
    (1990, &["SNES", "GG", "NEOGEO"]),
    (1989, &["SGX", "LYNX", "GB"]),
    (1988, &["PCECD", "GEN"]),
    (1987, &["PCE", "X68"]),
    (1986, &["A78", "FDS"]),
    (1985, &["SMS", "AMI", "ST"]),
    (1984, &["CPC"]),
    (1983, &["MSX", "NES", "SG"]),
    (1982, &["VEC", "A52", "PC98", "C64", "COL", "ZX"]),
    (1981, &["PC88", "DOS"]),
    (1980, &["GW"]),
    (1979, &["INTV", "A800"]),
    (1978, &["O2"]),
    (1977, &["A26"]),
    (1971, &["ARC"]),
];

/// Every system there is, newest first, with its year.
pub fn by_age() -> impl Iterator<Item = (&'static str, u16)> {
    YEARS.iter().flat_map(|(y, ids)| ids.iter().map(|id| (*id, *y)))
}

/// A platform's name. Steam's games and other PC programs are one platform.
pub fn platform(id: &str) -> &str {
    if platform_id(id) == crate::pc::ID { "Steam and PC" } else { named(id) }
}

pub fn platform_id(system: &str) -> &str {
    if system == "STEAM" { crate::pc::ID } else { system }
}

/// Whether a system's games are arcade sets, named by code and sharing files.
pub fn arcade(system: &str) -> bool {
    matches!(system, "ARC" | "NEOGEO")
}

pub fn system(id: &str) -> Option<&'static System> {
    SYSTEMS.iter().find(|s| s.id == id)
}

/// "Zelda, The - Link (USA) (Rev 1)" as a title and its edition.
pub fn split_name(name: &str) -> (String, Option<String>) {
    let at = name.find(['(', '[']).unwrap_or(name.len());
    let mut title = name[..at].trim().to_string();
    for a in ["The", "A", "An"] {
        let end = format!(", {a}");
        if let Some(i) = title.find(&end).filter(|i| matches!(title[i + end.len()..].chars().next(), None | Some(' '))) {
            title = format!("{a} {}{}", &title[..i], &title[i + end.len()..]);
            break;
        }
    }
    (title.replace(" - ", ": "), versions::edition(&name[at..]))
}

/// One short genre from the databases' many spellings, such as "Action,Platformer,2D".
pub fn genre(raw: &str) -> String {
    let low = raw.to_lowercase();
    // The first match wins, so narrower genres come before the broad ones they're filed under.
    const GENRES: [(&str, &str); 30] = [
        ("action rpg", "Action RPG"),
        ("role-playing", "RPG"),
        ("rpg", "RPG"),
        ("pinball", "Pinball"),
        ("puzzle", "Puzzle"),
        ("beat", "Beat 'em up"),
        ("wrestling", "Wrestling"),
        ("fighting", "Fighting"),
        ("platform", "Platformer"),
        ("light gun", "Light gun"),
        ("lightgun", "Light gun"),
        ("shoot", "Shooter"),
        ("racing", "Racing"),
        ("driving", "Racing"),
        ("run & gun", "Shooter"),
        ("fishing", "Sports"),
        ("sport", "Sports"),
        ("board", "Board and card"),
        ("card", "Board and card"),
        ("parlor", "Board and card"),
        ("casino", "Board and card"),
        ("gambling", "Board and card"),
        ("compilation", "Compilation"),
        ("strategy", "Strategy"),
        ("simulation", "Simulation"),
        ("education", "Educational"),
        ("music", "Music"),
        ("action adventure", "Action adventure"),
        ("adventure", "Adventure"),
        ("action", "Action"),
    ];
    GENRES.iter().find(|g| low.contains(g.0)).map_or_else(|| raw.replace(',', ", "), |g| g.1.to_string())
}

/// The folders games are played from. Downloads go in the first.
pub fn roots(data: &Path) -> Vec<PathBuf> {
    kept_in(data, true)
}

/// Drives and network folders games can be downloaded from.
pub fn sources(data: &Path) -> Vec<PathBuf> {
    kept_in(data, false)
}

fn kept_in(data: &Path, local: bool) -> Vec<PathBuf> {
    let all = Connection::open(data.join("deck.db")).map_err(Into::into).and_then(|db| {
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        folders(&db)
    });
    all.unwrap_or_default().into_iter().filter(|f| f.1 == local).map(|f| f.0).collect()
}

/// Every folder Deck looks in, and whether games are played from it.
pub fn folders(db: &Connection) -> Result<Vec<(PathBuf, bool)>> {
    let mut q = db.prepare("SELECT path,local FROM folder ORDER BY local DESC, place, rowid")?;
    let all = q.query_map([], |r| Ok((PathBuf::from(r.get::<_, String>(0)?), r.get(1)?)))?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
}

pub fn add_folder(db: &Connection, path: &Path, local: bool) -> Result<()> {
    // Without a separator at its end, or the like.
    let path: PathBuf = path.components().collect();
    for (p, _) in folders(db)? {
        anyhow::ensure!(p != path, "That folder is already added");
        anyhow::ensure!(!path.starts_with(&p), "It's already covered by {}", p.display());
        anyhow::ensure!(!p.starts_with(&path), "Remove {} first, which is inside it", p.display());
    }
    let text = path.to_str().context("This folder's name can't be read")?;
    db.execute("INSERT INTO folder(path,local) VALUES(?,?)", params![text, local])?;
    Ok(())
}

pub fn prefer_folder(db: &Connection, path: &Path) -> Result<()> {
    db.execute("UPDATE folder SET place=(SELECT min(place)-1 FROM folder) WHERE path=?", [path.to_str()])?;
    Ok(())
}

/// Everything in a folder or on a server is between these: "root/" and the first name after all of those.
fn ends(root: &Path) -> [String; 2] {
    let root = root.to_string_lossy();
    let sep = if root.contains("://") { '/' } else { std::path::MAIN_SEPARATOR };
    let root = root.trim_end_matches(sep);
    [sep, (sep as u8 + 1) as char].map(|c| format!("{root}{c}"))
}

/// Takes a folder and its games out of the library. Nothing on disk changes.
pub fn remove_folder(db: &Connection, path: &Path) -> Result<()> {
    let ends = ends(path);
    let tx = db.unchecked_transaction()?;
    tx.execute("DELETE FROM folder WHERE path=?", [path.to_str()])?;
    tx.execute("DELETE FROM game WHERE path>? AND path<?", ends)?;
    versions::settle_all(&tx)?;
    tx.commit()?;
    Ok(())
}

/// The data folder a library is in.
pub fn folder(db: &Connection) -> PathBuf {
    db.path().and_then(|p| Path::new(p).parent()).unwrap_or(Path::new("")).to_path_buf()
}

fn secs(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A file's name and size as one number, for spotting copies without holding a million names.
fn mark(name: &str, size: i64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (name.to_lowercase(), size).hash(&mut h);
    h.finish()
}

pub fn file_name(path: &str) -> &str {
    Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or(path)
}

struct File {
    path: String,
    /// Its title and edition, unless they're just its file's name.
    name: Option<(String, Option<String>)>,
    system: &'static str,
    size: i64,
    modified: i64,
}

/// The games a scan came across: a bit each.
#[derive(Default)]
struct Met(Vec<u64>);

impl Met {
    fn add(&mut self, id: usize) {
        if self.0.len() <= id / 64 {
            self.0.resize(id / 64 + 1024, 0);
        }
        self.0[id / 64] |= 1 << (id % 64);
    }
    fn has(&self, id: usize) -> bool {
        self.0.get(id / 64).is_some_and(|n| (n >> (id % 64)) & 1 == 1)
    }
}

/// Lists these files, writing only what's new or changed. Mostly nothing is.
fn list(db: &mut Connection, some: &mut Vec<File>, local: bool, met: &mut Met) -> Result<usize> {
    let mut fresh = Vec::new();
    let tx = db.transaction()?;
    for f in some.drain(..) {
        let was: Option<(usize, i64, i64)> = tx
            .prepare_cached("SELECT id,size,modified FROM game WHERE path=?")?
            .query_row([&f.path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        match was {
            Some((id, size, modified)) if (size, modified) == (f.size, f.modified) => met.add(id),
            _ => fresh.push(f),
        }
    }
    tx.commit()?;
    if fresh.is_empty() {
        return Ok(0);
    }
    // Short transactions keep the library usable during a long scan.
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for f in &fresh {
        let p = &f.path;
        let named = || (split_name(Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or(p)).0, versions::edition_of(p));
        let (title, edition) = f.name.clone().unwrap_or_else(named);
        let id = tx
            .prepare_cached(
                "INSERT INTO game(path,title,sort,system,edition,size,modified,local) VALUES(?,?,?,?,?,?,?,?)
                ON CONFLICT(path) DO UPDATE SET system=excluded.system,size=excluded.size,modified=excluded.modified,state=0 RETURNING id",
            )?
            .query_row(params![p, title, sort_key(&title), f.system, edition, f.size, f.modified, local], |r| r.get(0))?;
        if let Some(way) = f.name.as_ref().and_then(|_| whole::way(&whole::of(Path::new(p))?)) {
            tx.prepare_cached("UPDATE game SET bond=? WHERE id=?")?.execute(params![way.bond(), id])?;
        }
        met.add(id);
    }
    tx.commit()?;
    Ok(fresh.len())
}

/// Forgets the games under `root` that a scan didn't come across.
fn forget(db: &Connection, root: &Path, local: bool, met: &Met) -> Result<usize> {
    let mut gone: Vec<usize> = Vec::new();
    let mut q = db.prepare_cached("SELECT id FROM game WHERE path>? AND path<?")?;
    let mut rows = q.query(ends(root))?;
    while let Some(r) = rows.next()? {
        let id = r.get(0)?;
        if !met.has(id) {
            gone.push(id);
        }
    }
    drop(rows);
    if gone.is_empty() {
        return Ok(0);
    }
    let tx = db.unchecked_transaction()?;
    let mut n = 0;
    for id in gone {
        n += tx.prepare_cached("DELETE FROM game WHERE id=? AND local=?")?.execute(params![id, local])?;
    }
    tx.commit()?;
    Ok(n)
}

/// Gives what belongs to a game as a whole to another version of it, before one that turned out not to be a game goes.
fn hand_over(db: &Connection, path: &Path) -> Result<()> {
    let sql = "SELECT id,played,fav FROM game WHERE path=? AND (played>0 OR fav>0)";
    let row = db.prepare_cached(sql)?.query_row([path.to_str()], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))).optional()?;
    let Some((id, played, fav)) = row else { return Ok(()) };
    let kin: Vec<u32> = versions::family(db, id)?.into_iter().filter(|k| *k != id).collect();
    db.execute(
        "UPDATE game SET played=max(played,?1),fav=max(fav,?2) WHERE id=
            (SELECT id FROM game WHERE id IN (SELECT value FROM json_each(?3)) ORDER BY system='SWITCH' DESC, local DESC, id LIMIT 1)",
        params![played, fav, format!("{kin:?}")],
    )?;
    Ok(())
}

/// Lists new and changed files and forgets missing ones, first on this device and then in `sources`. A folder that
/// isn't there (an unplugged drive) is left alone.
pub fn scan(db: &mut Connection, roots: &[PathBuf], sources: &[PathBuf]) -> Result<usize> {
    let by_ext = endings();
    let data = folder(db);
    let programs = pc::Seek::new(&data, roots);
    let changed_names = std::fs::metadata(data.join("ports.txt")).and_then(|m| m.modified()).map_or(0, secs);
    let mut changed = 0;
    let mut have = std::collections::HashSet::new();
    for (root, local) in roots.iter().map(|r| (r, true)).chain(sources.iter().map(|r| (r, false))) {
        if !root.is_dir() {
            continue;
        }
        if !local && have.is_empty() {
            let mut q = db.prepare("SELECT path,size FROM game WHERE local=1")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                have.insert(mark(file_name(r.get_ref(0)?.as_str()?), r.get(1)?));
            }
        }
        let mut met = Met::default();
        let mut some: Vec<File> = Vec::new();
        let mut broken = false;
        let mut all = walkdir::WalkDir::new(root).follow_links(true).into_iter();
        while let Some(entry) = all.next() {
            let Ok(entry) = entry else {
                broken = true;
                continue;
            };
            let path = entry.path();
            let is_dir = entry.file_type().is_dir();
            // On its way here.
            if is_dir && path.extension().is_some_and(|e| e == &whole::PART[1..]) {
                all.skip_current_dir();
                continue;
            }
            if let Some(run) = Some(path).filter(|_| local && is_dir && entry.depth() > 0).and_then(whole::run) {
                all.skip_current_dir();
                if let (Some(system), Some(p), Ok(meta)) = (system_in(&run), run.to_str(), run.metadata()) {
                    let name = Some(name_in(&data, p, system));
                    let modified = meta.modified().map_or(0, secs);
                    let modified = if system == pc::ID { modified.max(changed_names) } else { modified };
                    some.push(File { path: p.into(), name, system, size: meta.len() as i64, modified });
                }
                continue;
            }
            if local {
                let game = programs.at(root, path, is_dir, |f| system_of(f, by_ext).is_some());
                if is_dir && (game.is_some() || path.extension().is_some_and(|e| e == "app")) {
                    all.skip_current_dir();
                }
                if let Some((game, meta)) = game.and_then(|g| Some((g.to_str()?.to_string(), g.metadata().ok()?))) {
                    let pc::Name { title, edition, .. } = pc::name(&data, &game);
                    let modified = meta.modified().map_or(0, secs).max(changed_names);
                    some.push(File { path: game, name: Some((title, edition)), system: pc::ID, size: meta.len() as i64, modified });
                    continue;
                }
            }
            if !entry.file_type().is_file() || path.file_name().and_then(|n| n.to_str()).is_none_or(later_disc) {
                continue;
            }
            let Some(system) = system_of(path, by_ext) else { continue };
            if system.id == "SWITCH" && switch::is_extra(path) {
                hand_over(db, path)?;
                continue;
            }
            let (Ok(meta), Some(p)) = (entry.metadata(), path.to_str()) else { continue };
            let size = meta.len() as i64;
            // Already downloaded, or put on the device by hand.
            if !local && have.contains(&mark(file_name(p), size)) {
                continue;
            }
            // A number says nothing, but its folder may.
            let coded = switch::FILES.contains(&ext(path).as_str()) && path.file_stem().and_then(|n| n.to_str()).is_some_and(switch::coded);
            let dir = path.parent().filter(|d| coded && *d != root).and_then(Path::file_name).and_then(|n| n.to_str());
            let name = dir.filter(|d| !SYSTEMS.iter().any(|s| s.owns(d))).map(split_name);
            some.push(File { path: p.into(), name, system: system.id, size, modified: meta.modified().map_or(0, secs) });
            if some.len() == 2000 {
                changed += list(db, &mut some, local, &mut met)?;
            }
        }
        changed += list(db, &mut some, local, &mut met)?;
        if !broken {
            changed += forget(db, root, local, &met)?;
        }
    }
    if changed > 0 {
        let tx = db.transaction()?;
        versions::settle_all(&tx)?;
        tx.commit()?;
    }
    Ok(changed)
}

/// Lists the games the player's server offers. While it's away, or its list is the same, nothing changes.
pub fn scan_server(db: &mut Connection, server: &Server) -> Result<usize, Fail> {
    let root = PathBuf::from(&server.door.address);
    // Read again after anything came or went here, which can change what's left to offer.
    let here = |db: &Connection| -> Result<String> {
        let [a, b] = ends(&root);
        let sql = "SELECT (SELECT count(*)||' '||total(id) FROM game WHERE local=1)||' '||(SELECT count(*) FROM game WHERE path>? AND path<?)";
        Ok(db.query_row(sql, [a, b], |r| r.get(0))?)
    };
    let was = cloud::kept(db, "offers").and_then(|v| Some(v.strip_suffix(&here(db).ok()?)?.trim().to_string()));
    let Some(mut page) = server.offers(None, was.as_deref())? else { return Ok(0) };
    let tag = page.tag.take();
    let mut have: HashMap<u64, usize> = HashMap::new();
    {
        let mut q = db.prepare("SELECT path,size,id FROM game WHERE local=1")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            have.insert(mark(file_name(r.get_ref(0)?.as_str()?), r.get(1)?), r.get(2)?);
        }
    }
    let data = folder(db);
    let (mut met, mut changed, mut sure) = (Met::default(), 0, true);
    loop {
        let (mut some, mut twins, mut clouds, mut wholes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let same = wholes_here(db, &page.games)?;
        for g in page.games {
            let Some(system) = offered(&g) else { continue };
            if system == "SWITCH" && g.whole.is_none() && switch::is_extra(Path::new(&g.file)) {
                continue;
            }
            if let Some((shelf, name)) = &g.whole {
                let path = format!("{}/{}/{shelf}/{name}/{}", server.door.address, g.id, g.file);
                if let Some(id) = same.get(&g.id) {
                    // Where it came from can have moved.
                    let sql = "UPDATE game SET origin=? WHERE id=? AND origin<>?1 AND origin>? AND origin<?";
                    let [a, b] = ends(&root);
                    db.prepare_cached(sql)?.execute(params![path, id, a, b])?;
                    if let Some(v) = g.version {
                        wholes.push((*id, g.id.clone(), v));
                    }
                    if let Some(way) = whole::way(&Path::new(shelf).join(name)) {
                        let sql = "UPDATE game SET bond=? WHERE id=? AND bond IS NOT ?1";
                        changed += db.prepare_cached(sql)?.execute(params![way.bond(), id])?;
                    }
                    twins.push((*id, g.id));
                } else {
                    let name = Some(name_in(&data, &path, system));
                    some.push(File { path, name, system, size: g.size, modified: 0 });
                }
                continue;
            }
            match have.get(&mark(&g.file, g.size)) {
                Some(id) => {
                    clouds.push((Ok(*id), g.cloud));
                    twins.push((*id, g.id));
                }
                None => {
                    let path = format!("{}/{}/{}", server.door.address, g.id, g.file);
                    clouds.push((Err(path.clone()), g.cloud));
                    some.push(File { path, name: None, system, size: g.size, modified: 0 });
                }
            }
        }
        while !some.is_empty() {
            let rest = some.split_off(some.len().min(2000));
            changed += list(db, &mut some, false, &mut met)?;
            some = rest;
        }
        // The same game here goes by the server's id, so their saves meet.
        let tx = db.transaction()?;
        for (id, name) in twins {
            tx.prepare_cached("INSERT OR REPLACE INTO kept SELECT 'twin:'||path,? FROM game WHERE id=?")?.execute(params![name, id])?;
        }
        for (game, cloud) in clouds {
            changed += match game {
                Ok(id) => tx.prepare_cached("UPDATE game SET cloud=? WHERE id=? AND cloud IS NOT ?1")?.execute(params![cloud, id])?,
                Err(path) => tx.prepare_cached("UPDATE game SET cloud=? WHERE path=? AND cloud IS NOT ?1")?.execute(params![cloud, path])?,
            };
        }
        tx.commit()?;
        for (id, name, version) in wholes {
            match behind(db, server, id, &name, &version)? {
                Some(n) => changed += n,
                None => sure = false,
            }
        }
        let Some(next) = page.next else { break };
        page = server.offers(Some(&next), None)?.context("The server's list changed")?;
        if page.next.as_ref() == Some(&next) {
            return Err(Fail::Other("the server's list has no end".into()));
        }
    }
    changed += forget(db, &root, false, &met)?;
    if changed > 0 {
        let tx = db.transaction()?;
        versions::settle_all(&tx)?;
        tx.commit()?;
    }
    if let Some(tag) = tag.filter(|_| sure) {
        let v = format!("{tag} {}", here(db)?);
        cloud::keep(db, "offers", &v)?;
    }
    Ok(changed)
}

/// Notes which version of a whole folder is here, and the files that came with it.
pub fn got<'a>(db: &Connection, dir: &Path, run: &Path, version: &str, files: impl Iterator<Item = &'a str>) -> Result<()> {
    let all = serde_json::json!({ "version": version, "files": files.collect::<Vec<_>>() });
    cloud::keep(db, &format!("got:{}", dir.to_string_lossy()), &all.to_string())?;
    db.execute("DELETE FROM kept WHERE name=?", [format!("new:{}", run.to_string_lossy())])?;
    Ok(())
}

fn had(db: &Connection, dir: &Path) -> Option<(String, HashSet<String>)> {
    let v: serde_json::Value = serde_json::from_str(&cloud::kept(db, &format!("got:{}", dir.to_string_lossy()))?).ok()?;
    let files = v["files"].as_array()?.iter().filter_map(|f| f.as_str().map(Into::into)).collect();
    Some((v["version"].as_str()?.into(), files))
}

/// Notes whether a whole folder here isn't what the server has now, and answers if that's news. Nothing if it can't tell.
fn behind(db: &Connection, server: &Server, id: usize, name: &str, version: &str) -> Result<Option<usize>> {
    let path: String = db.query_row("SELECT path FROM game WHERE id=?", [id], |r| r.get(0))?;
    let at = Path::new(&path);
    // Only one that Deck downloaded.
    let Some(dir) = whole::of(at) else { return Ok(Some(0)) };
    let late = match had(db, &dir) {
        Some((v, _)) => v != version,
        // From before versions were noted.
        None => {
            let (Ok(made), Ok(kept)) = (server.files(name), whole::kept(&dir)) else { return Ok(None) };
            let same = made.files.iter().filter(|f| !kept.contains(&f.0)).all(|(p, n)| whole::join(&dir, p).metadata().is_ok_and(|m| m.len() == *n));
            if same {
                got(db, &dir, at, made.version.as_deref().unwrap_or(version), made.files.iter().map(|f| f.0.as_str()))?;
            }
            !same
        }
    };
    let key = format!("new:{path}");
    if !late {
        return Ok(Some(db.execute("DELETE FROM kept WHERE name=?", [key])?));
    }
    let news = cloud::kept(db, &key).as_deref() != Some(version);
    cloud::keep(db, &key, version)?;
    Ok(Some(news.into()))
}

/// The games here that have an update on the server.
pub fn late(db: &Connection) -> Result<HashSet<String>> {
    let mut q = db.prepare("SELECT g.title FROM kept k JOIN game g ON g.path=substr(k.name,5) WHERE k.name>'new:' AND k.name<'new;' AND g.local=1")?;
    let all = q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(all)
}

/// The games on this device that are the same whole folders as ones on offer, by the ids of those.
fn wholes_here(db: &Connection, games: &[Offer]) -> Result<HashMap<String, usize>> {
    let mut by_file: HashMap<String, Vec<(String, &str)>> = HashMap::new();
    for g in games {
        if let Some((_, name)) = &g.whole {
            let end = format!("/{name}/{}", g.file).to_lowercase();
            let file = file_name(&end).to_string();
            let all = by_file.entry(file.clone()).or_default();
            // One that was here before it was added can be in any folder.
            match name.rsplit_once('/') {
                Some((_, "Original")) if file.contains("[0100") => all.push((format!("/{file}"), &g.id)),
                Some((_, own)) if own != "Original" => all.push((format!("/{own}/{}", g.file).to_lowercase(), &g.id)),
                _ => {}
            }
            all.push((end, &g.id));
        }
    }
    let mut out = HashMap::new();
    if by_file.is_empty() {
        return Ok(out);
    }
    let mut q = db.prepare("SELECT path,id FROM game WHERE local=1")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let path = r.get_ref(0)?.as_str()?.to_lowercase();
        let Some(all) = by_file.get(file_name(&path)) else { continue };
        let path = path.replace('\\', "/");
        for (_, id) in all.iter().filter(|(end, _)| path.ends_with(end)) {
            out.insert(id.to_string(), r.get(1)?);
        }
    }
    let added = "SELECT k.value,g.id FROM kept k JOIN game g ON g.path=substr(k.name,6)
        WHERE k.name>'twin:' AND k.name<'twin;' AND (k.value LIKE 'PART-%' OR k.value LIKE 'FOLDER-%') AND g.local=1";
    let mut q = db.prepare(added)?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if games.iter().any(|g| g.id == id) {
            out.entry(id).or_insert(r.get(1)?);
        }
    }
    Ok(out)
}

/// Whether a name can be a file's on any device, and only that.
pub fn plain_name(name: &str) -> bool {
    let bad = |c: char| c.is_control() || "/\\:*?\"<>|".contains(c);
    !name.is_empty() && name.len() <= 240 && !name.contains(bad) && !name.starts_with('.') && !name.ends_with(['.', ' '])
}

/// The system of a game on offer, if Deck knows it and its name can be a file's on any device.
fn offered(g: &Offer) -> Option<&'static str> {
    if let Some((shelf, name)) = &g.whole {
        let id = g.id.strip_prefix(if name.contains('/') { "PART-" } else { "FOLDER-" }).is_some_and(|sum| sum.len() == 40 && sum.bytes().all(|b| b.is_ascii_hexdigit()));
        let safe = id && whole::shelf(shelf) && whole::slot(name) && whole::inside(&g.file) && g.size > 0;
        // A shortcut leads to something on whoever's device it's from.
        let link = g.file.to_lowercase().ends_with(".lnk");
        return if safe && !link { system_in(&Path::new(shelf).join(name).join(&g.file)) } else { None };
    }
    if !plain_name(&g.file) || g.size <= 0 {
        return None;
    }
    let (sys, sum) = g.id.split_once('-')?;
    let sys = if sys == "ARCADE" { "ARC" } else { sys };
    let plain = sum.len() <= 64 && !sum.is_empty() && sum.bytes().all(|b| b.is_ascii_alphanumeric());
    system(sys).map(|s| s.id).filter(|id| plain && *id == sys && !["STEAM", pc::ID].contains(id))
}

/// Copies a game from its source to this device. `step` hears how far along it is and stops it by returning false;
/// a stopped or failed copy leaves nothing behind. One that's here already is updated.
pub fn download(db: &mut Connection, id: u32, root: &Path, mut step: impl FnMut(f32) -> bool) -> Result<bool> {
    if db.query_row("SELECT local=1 FROM game WHERE id=?", [id], |r| r.get(0))? {
        return renew(db, id, step);
    }
    let (from, system): (String, String) =
        db.query_row("SELECT path,system FROM game WHERE id=? AND local=0", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if let Some(name) = server::id_in(&from) {
        if whole::of(Path::new(&from)).is_some() {
            return fetch_whole(db, id, &from, name, root, step);
        }
        return fetch(db, id, &from, name, &root.join(&system), step);
    }
    let from_at = Path::new(&from);
    let size = std::fs::metadata(from_at).context("Its drive or network folder isn't connected")?.len();
    // The index goes last, so a disc isn't there until all of it is.
    let mut files = parts(from_at);
    files.push(from_at.to_path_buf());
    let mut total = 0;
    for f in &files {
        total += std::fs::metadata(f)?.len();
    }
    let dir = root.join(&system);
    std::fs::create_dir_all(&dir).context("Couldn't make a folder for it")?;
    let to = dir.join(file_name(&from));
    anyhow::ensure!(!to.exists(), "A file with this name is already on this device");
    let part = dir.join(format!("{}.part", file_name(&from)));
    let mut made: Vec<PathBuf> = Vec::new();
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    let mut copy = |file: &Path| -> Result<bool> {
        let to = dir.join(file.file_name().context("A file has no name")?);
        let mut src = std::fs::File::open(file).context("The download was interrupted")?;
        let end = done + src.metadata()?.len();
        // Discs can share one.
        if to.metadata().is_ok_and(|m| m.len() == end - done) {
            done = end;
            return Ok(step(done as f32 / total.max(1) as f32));
        }
        anyhow::ensure!(!to.exists(), "A file with this name is already on this device");
        let mut out = std::fs::File::create(&part)?;
        loop {
            let n = src.read(&mut buf).context("The download was interrupted")?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).context("Couldn't save it. Is this device full?")?;
            done += n as u64;
            if !step(done as f32 / total.max(1) as f32) {
                return Ok(false);
            }
        }
        anyhow::ensure!(done == end, "The download was interrupted");
        out.sync_all()?;
        std::fs::rename(&part, &to)?;
        made.push(to);
        Ok(true)
    };
    let how = files.iter().map(|f| copy(f)).find(|r| !matches!(r, Ok(true))).unwrap_or(Ok(true));
    if !matches!(how, Ok(true)) {
        let _ = std::fs::remove_file(&part);
        made.iter().for_each(|f| drop(std::fs::remove_file(f)));
        return how;
    }
    landed(db, id, &from, &to, size)?;
    Ok(true)
}

const FULL: &str = "Couldn't save it. Is this device full?";

/// Fetches a game's files. False if `step` stopped it.
fn pull(server: &Server, name: &str, files: &[(PathBuf, u64)], step: &mut impl FnMut(f32) -> bool) -> Result<bool> {
    for (at, size) in files {
        std::fs::File::create(at).and_then(|f| f.set_len(*size)).context(FULL)?;
    }
    if !pull_some(server, name, files, &[(0, files.iter().map(|f| f.1).sum())], step)? {
        return Ok(false);
    }
    for (at, _) in files.iter().filter(|f| f.1 > 1 << 20 || files.len() == 1) {
        std::fs::OpenOptions::new().write(true).open(at)?.sync_all()?;
    }
    Ok(true)
}

/// Fetches some stretches of a game's files, in pieces and several at once if its server can, into files that are there.
fn pull_some(server: &Server, name: &str, files: &[(PathBuf, u64)], want: &[(u64, u64)], step: &mut impl FnMut(f32) -> bool) -> Result<bool> {
    const CUT: &str = "The download was interrupted";
    let final_no = |e: &Fail| matches!(e, Fail::Key | Fail::Barred | Fail::Never | Fail::Stale);
    let line = server::line();
    let size: u64 = files.iter().map(|f| f.1).sum();
    let due: u64 = want.iter().map(|w| w.1 - w.0).sum();
    let piece = (due / server::PIECES as u64).clamp(512 << 10, 8 << 20);
    let mut todo: Vec<(u64, u64)> = want.iter().flat_map(|&(a, b)| (a..b).step_by(piece as usize).map(move |n| (n, b.min(n + piece)))).collect();
    let Some(&(from, to)) = todo.first() else { return Ok(true) };
    let mut tries = 0;
    let first = loop {
        match server.part(&line, name, from, to) {
            Ok(p) => break p,
            Err(e) if final_no(&e) || tries == 4 => anyhow::bail!(server::lost(&e)),
            Err(_) if !step(0.0) => return Ok(false),
            Err(_) => tries += 1,
        }
        std::thread::sleep(Duration::from_millis(400 * tries));
    };
    // Without pieces, it's all one.
    if !first.some {
        todo = want.to_vec();
    }
    let (next, done, quit) = (AtomicUsize::new(1), AtomicU64::new(0), AtomicBool::new(false));
    // Fills one piece, carrying on from where it was if the connection drops or goes quiet.
    let fill = |(mut at, to): (u64, u64), mut got: Option<server::Part>| -> Result<()> {
        let mut out = whole::Spread::new(files);
        let (mut buf, mut tries) = (vec![0u8; 64 << 10], 0);
        while at < to && !quit.load(Relaxed) {
            let had = at;
            match got.take().map_or_else(|| server.part(&line, name, at, to), Ok) {
                Ok(mut p) => {
                    let same = p.size.is_none_or(|n| n == size);
                    anyhow::ensure!(same, "This game changed on your server. Try again in a moment");
                    let mut skip = at - p.from;
                    while at < to && !quit.load(Relaxed) {
                        let most = if skip > 0 { skip } else { to - at }.min(buf.len() as u64) as usize;
                        let Ok(n @ 1..) = p.body.read(&mut buf[..most]) else { break };
                        if skip > 0 {
                            skip -= n as u64;
                            continue;
                        }
                        out.write(at, &buf[..n]).context(FULL)?;
                        at += n as u64;
                        done.fetch_add(n as u64, Relaxed);
                    }
                    // Read to its end, so the next piece can use the connection.
                    if at == to && p.some {
                        let _ = p.body.read(&mut buf);
                    }
                }
                Err(e) if final_no(&e) => anyhow::bail!(server::lost(&e)),
                Err(_) => {}
            }
            tries = if at > had { 0 } else { tries + 1 };
            anyhow::ensure!(tries < 6, CUT);
            std::thread::sleep(Duration::from_millis(300 * tries));
        }
        Ok(())
    };
    let work = |first: Option<server::Part>| -> Result<()> {
        let run = || -> Result<()> {
            if first.is_some() {
                fill(todo[0], first)?;
            }
            while let Some(&one) = todo.get(next.fetch_add(1, Relaxed)).filter(|_| !quit.load(Relaxed)) {
                fill(one, None)?;
            }
            Ok(())
        };
        run().inspect_err(|_| quit.store(true, Relaxed))
    };
    std::thread::scope(|s| -> Result<()> {
        let work = &work;
        let mut all = vec![s.spawn(move || work(Some(first)))];
        all.extend((1..todo.len().min(server::PIECES)).map(|_| s.spawn(move || work(None))));
        while all.iter().any(|t| !t.is_finished()) {
            if !step(done.load(Relaxed) as f32 / due as f32) {
                quit.store(true, Relaxed);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        all.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| Err(anyhow::anyhow!(CUT))))
    })?;
    Ok(done.load(Relaxed) == due)
}

/// Brings a whole folder up to what the server has now, fetching only what's in none of its files. What the player added
/// or changed in there stays, and so do saves.
fn renew(db: &mut Connection, id: u32, mut step: impl FnMut(f32) -> bool) -> Result<bool> {
    let (path, origin): (String, Option<String>) = db.query_row("SELECT path,origin FROM game WHERE id=?", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let dir = whole::of(Path::new(&path)).context("Its deck.txt is gone, so Deck can't update it")?;
    let server = server::get(&folder(db)).context("Sign in to its server first, in Settings → Server")?;
    let name = cloud::kept(db, &format!("twin:{path}")).context(server::lost(&Fail::Never))?;
    let Some(new) = server.sums(&name, |_| step(0.0)).map_err(|e| anyhow::anyhow!(server::lost(&e)))? else { return Ok(false) };
    let landed = dir.join(whole::MARK).metadata()?.modified()?;
    let mut kept = whole::kept(&dir)?;
    let had = had(db, &dir).map(|h| h.1);
    let start = Path::new(&path).strip_prefix(&dir)?.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("/");
    let changed = |rel: &str| whole::join(&dir, rel).metadata().and_then(|m| m.modified()).map_or(true, |t| t > landed);
    let theirs = |rel: &str| had.as_ref().is_some_and(|h| !h.contains(rel)) || new.saves.as_ref().is_some_and(|s| whole::save(rel, s)) || changed(rel);

    let mut here: Vec<String> = new.files.iter().map(|f| f.path.clone()).chain(had.iter().flatten().cloned()).chain([start.clone()]).collect();
    here.sort();
    here.dedup();
    let own: Vec<(PathBuf, u64)> = here.iter().map(|rel| whole::join(&dir, rel)).map(|p| (p.metadata().map_or(0, |m| if m.is_file() { m.len() } else { 0 }), p)).map(|(n, p)| (p, n)).collect();
    let Some(sums) = delta::read(&own, new.block, &mut |f| step(f * 0.3))? else { return Ok(false) };
    let local: Vec<Summed> = here.into_iter().zip(&own).zip(sums).filter(|((_, o), _)| o.0.is_file()).map(|((path, o), sums)| Summed { path, size: o.1, sums }).collect();
    let old = Old::new(&local, new.block);
    let mut todo: Vec<(usize, Vec<Take>)> = Vec::new();
    for (i, f) in new.files.iter().enumerate().filter(|f| !old.has(f.1)) {
        let run = f.path == new.run;
        if !run && whole::join(&dir, &f.path).exists() && (kept.contains(&f.path) || theirs(&f.path)) {
            kept.insert(f.path.clone());
        } else {
            todo.push((i, old.takes(f)));
        }
    }
    kept.remove(&new.run);

    let part = dir.with_file_name(format!(".{}{}", dir.file_name().unwrap_or_default().to_string_lossy(), whole::PART));
    let _ = std::fs::remove_dir_all(&part);
    let mut build = || -> Result<bool> {
        let all: Vec<(PathBuf, u64)> = new.files.iter().map(|f| (whole::join(&part, &f.path), f.size)).collect();
        let starts: Vec<u64> = all.iter().scan(0, |at, f| { *at += f.1; Some(*at - f.1) }).collect();
        let total = todo.iter().map(|t| all[t.0].1).sum::<u64>().max(1) as f32;
        let (mut want, mut copied) = (Vec::new(), 0);
        for (i, takes) in &todo {
            let (at, size) = &all[*i];
            std::fs::create_dir_all(at.parent().unwrap_or(&part)).context("Couldn't make a folder for it")?;
            let mut out = std::fs::File::create(at).context(FULL)?;
            out.set_len(*size).context(FULL)?;
            for t in takes {
                let mut from = std::fs::File::open(whole::join(&dir, &local[t.of].path))?;
                from.seek(SeekFrom::Start(t.from))?;
                out.seek(SeekFrom::Start(t.at))?;
                let mut left = t.size;
                while left > 0 {
                    let n = std::io::copy(&mut (&mut from).take(left.min(64 << 20)), &mut out).context(FULL)?;
                    ensure!(n > 0, "One of its files changed in the meantime. Try again.");
                    left -= n;
                    copied += n;
                    if !step(0.3 + 0.1 * copied as f32 / total) {
                        return Ok(false);
                    }
                }
            }
            want.extend(delta::lacks(takes, *size).into_iter().map(|(a, b)| (starts[*i] + a, starts[*i] + b)));
        }
        if !pull_some(&server, &name, &all, &want, &mut |f| step(0.4 + f * 0.5))? {
            return Ok(false);
        }
        let made: Vec<(PathBuf, u64)> = todo.iter().map(|t| all[t.0].clone()).collect();
        let Some(sums) = delta::read(&made, new.block, &mut |f| step(0.9 + f * 0.1))? else { return Ok(false) };
        ensure!(todo.iter().zip(&sums).all(|(t, s)| new.files[t.0].sums == *s), "This game changed on your server. Try again in a moment");
        for (at, _) in &made {
            let f = std::fs::OpenOptions::new().write(true).open(at)?;
            f.sync_all()?;
            // Not the player's change, should this stop halfway.
            f.set_modified(landed)?;
        }

        const HELD: &str = "Couldn't put the update in its folder. Is the game still running?";
        let still: HashSet<String> = new.files.iter().map(|f| f.path.to_lowercase()).collect();
        let old_ones = had.iter().flatten().filter(|f| **f != start).chain([&start]);
        let left: Vec<&String> = old_ones.filter(|f| !still.contains(&f.to_lowercase()) && !kept.contains(*f) && !theirs(f)).collect();
        let drop_one = |rel: &str| {
            let at = whole::join(&dir, rel);
            let _ = std::fs::remove_file(&at);
            let _ = at.parent().filter(|d| *d != dir).map(std::fs::remove_dir);
        };
        left.iter().filter(|f| ***f != start).for_each(|f| drop_one(f));
        // What starts it goes last, so a game that's running is left as it was.
        for last in [false, true] {
            for (i, _) in todo.iter().filter(|t| (new.files[t.0].path == new.run) == last) {
                let to = whole::join(&dir, &new.files[*i].path);
                std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
                std::fs::rename(&all[*i].0, to).context(HELD)?;
            }
        }
        left.iter().filter(|f| ***f == start).for_each(|f| drop_one(f));
        #[cfg(unix)]
        std::fs::set_permissions(whole::join(&dir, &new.run), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        whole::write(&dir, &new.run, new.saves.as_deref(), &kept.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(true)
    };
    let how = build();
    let _ = std::fs::remove_dir_all(&part);
    if !matches!(how, Ok(true)) {
        return how;
    }
    let run = whole::join(&dir, &new.run);
    let (to, meta) = (run.to_str().context("This file's name can't be read")?, run.metadata()?);
    let origin = origin.map(|o| whole::of(Path::new(&o)).map_or(o, |d| format!("{}/{}", d.display(), new.run)));
    let tx = db.transaction()?;
    tx.execute("DELETE FROM game WHERE path IN (?,?) AND id<>?", params![to, origin, id])?;
    tx.execute("UPDATE game SET path=?,origin=?,size=?,modified=? WHERE id=?", params![to, origin, meta.len() as i64, meta.modified().map_or(0, secs), id])?;
    if to != path {
        tx.execute("DELETE FROM kept WHERE name IN ('twin:'||?1,'new:'||?1)", [&path])?;
        cloud::keep(&tx, &format!("twin:{to}"), &name)?;
    }
    got(&tx, &dir, &run, &new.version, new.files.iter().map(|f| f.path.as_str()))?;
    tx.commit()?;
    Ok(true)
}

fn server_of(db: &Connection, from: &str) -> Result<Server> {
    let server = server::get(&folder(db)).filter(|s| from.starts_with(&format!("{}/", s.door.address)));
    server.context("Sign in to its server first, in Settings → Server")
}

/// Downloads a game that's a whole folder.
fn fetch_whole(db: &mut Connection, id: u32, from: &str, name: &str, root: &Path, mut step: impl FnMut(f32) -> bool) -> Result<bool> {
    const THERE: &str = "A folder with this name is already on this device";
    let server = server_of(db, from)?;
    let away = whole::of(Path::new(from)).context("It has no folder")?;
    let within = away.to_str().and_then(|a| a.split_once("://")?.1.splitn(3, '/').nth(2));
    let (shelf, name_there) = within.and_then(|w| w.split_once('/')).filter(|w| whole::shelf(w.0) && whole::slot(w.1)).context("Its folder can't have that name")?;
    let run = from.strip_prefix(&format!("{}/", away.display())).context("Nothing in it can be started")?;
    let to = whole::join(&root.join(shelf), name_there);
    let part = to.with_file_name(format!(".{}{}", file_name(name_there), whole::PART));
    ensure!(!to.join(whole::MARK).exists() && !whole::join(&to, run).exists(), THERE);
    let server::Made { files, saves, version } = server.files(name)?;
    let size: i64 = db.query_row("SELECT size FROM game WHERE id=?", [id], |r| r.get(0))?;
    let same = files.iter().any(|f| f.0 == run) && files.iter().map(|f| f.1 as u128).sum::<u128>() == size as u128;
    ensure!(same, "This game changed on your server. Try again in a moment");
    let _ = std::fs::remove_dir_all(&part);
    let mut get = || -> Result<bool> {
        let new: Vec<(PathBuf, u64)> = files.iter().map(|f| (whole::join(&part, &f.0), f.1)).collect();
        for (at, _) in &new {
            std::fs::create_dir_all(at.parent().unwrap_or(&part)).context("Couldn't make a folder for it")?;
        }
        if !pull(&server, name, &new, &mut step)? {
            return Ok(false);
        }
        // What's left there from before is the player's, such as saves, so it stays. What starts it goes last, so it
        // isn't there until all of it is.
        let mut kept = Vec::new();
        for last in [false, true] {
            for (rel, _) in files.iter().filter(|f| (f.0 == run) == last) {
                let at = whole::join(&to, rel);
                if at.exists() {
                    kept.push(rel.as_str());
                } else {
                    std::fs::create_dir_all(at.parent().unwrap_or(&to))?;
                    std::fs::rename(whole::join(&part, rel), at).context("Couldn't put it in its folder")?;
                }
            }
        }
        #[cfg(unix)]
        std::fs::set_permissions(whole::join(&to, run), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        whole::write(&to, run, saves.as_deref(), &kept)?;
        Ok(true)
    };
    let how = get();
    let _ = std::fs::remove_dir_all(&part);
    if matches!(how, Ok(true)) {
        let run = whole::join(&to, run);
        landed(db, id, from, &run, run.metadata()?.len())?;
        // Updates go by the server's name for it.
        cloud::keep(db, &format!("twin:{}", run.to_string_lossy()), name)?;
        if let Some(v) = version {
            got(db, &to, &run, &v, files.iter().map(|f| f.0.as_str()))?;
        }
    }
    how
}

/// Deletes the files of a whole folder that came from the server and haven't changed since. Its saves can be in there.
fn remove_whole(db: &Connection, id: u32, path: &Path, origin: &str, name: &str) -> Result<()> {
    let files = server_of(db, origin)?.files(name)?.files;
    let dir = whole::of(path).context("Its deck.txt is gone, so Deck can't tell what's the game's. Delete its folder yourself.")?;
    // The server can have a newer one by now.
    let came = had(db, &dir).map_or_else(|| files.iter().map(|f| (f.0.clone(), Some(f.1))).collect::<Vec<_>>(), |h| h.1.into_iter().map(|f| (f, None)).collect());
    let kept = whole::kept(&dir)?;
    let landed = dir.join(whole::MARK).metadata()?.modified()?;
    std::fs::remove_file(path).context("Couldn't delete it. Is it still running?")?;
    for (rel, size) in came.iter().filter(|f| !kept.contains(&f.0)) {
        let at = whole::join(&dir, rel);
        if at.symlink_metadata().is_ok_and(|m| m.is_file() && size.is_none_or(|n| m.len() == n) && m.modified().is_ok_and(|t| t <= landed)) {
            let _ = std::fs::remove_file(at);
        }
    }
    std::fs::remove_file(dir.join(whole::MARK))?;
    // Only empty ones go.
    for d in walkdir::WalkDir::new(&dir).contents_first(true).into_iter().flatten().filter(|d| d.file_type().is_dir()) {
        let _ = std::fs::remove_dir(d.path());
    }
    if whole::way(&dir).is_some() {
        for d in dir.ancestors().skip(1).take(2) {
            let _ = std::fs::remove_dir(d);
        }
    }
    gone(db, id, origin, 0)?;
    db.execute("DELETE FROM kept WHERE name IN (?,?)", [format!("got:{}", dir.to_string_lossy()), format!("new:{}", path.to_string_lossy())])?;
    db.execute("UPDATE game SET size=? WHERE id=?", params![files.iter().map(|f| f.1 as i64).sum::<i64>(), id])?;
    Ok(())
}

/// Downloads a game from the player's server.
fn fetch(db: &mut Connection, id: u32, from: &str, name: &str, dir: &Path, mut step: impl FnMut(f32) -> bool) -> Result<bool> {
    let server = server_of(db, from)?;
    let size: i64 = db.query_row("SELECT size FROM game WHERE id=?", [id], |r| r.get(0))?;
    std::fs::create_dir_all(dir).context("Couldn't make a folder for it")?;
    let to = dir.join(file_name(from));
    // Arcade games share files such as a board's BIOS, so ones already here are used, and stay when a game goes.
    let arcade = dir.file_name().and_then(|n| n.to_str()).is_some_and(arcade);
    let shared = arcade && to.metadata().is_ok_and(|m| m.len() == size as u64);
    anyhow::ensure!(shared || !to.exists(), "A file with this name is already on this device");
    let needs = if arcade { server.needs(name)? } else { vec![] };
    let needs = needs.into_iter().enumerate().map(|(i, (file, n))| (format!("{name}/needs/{i}"), dir.join(file), n));
    let mut left: Vec<(String, PathBuf, u64)> = needs.filter(|f| !f.1.exists()).collect();
    // The game goes last, so it isn't there until all it needs is.
    if !shared {
        left.push((name.into(), to.clone(), size as u64));
    }
    let (total, mut done) = (left.iter().map(|f| f.2).sum::<u64>() as f32, 0);
    for (name, to, n) in &left {
        let part = dir.join(format!("{}.part", file_name(&to.to_string_lossy())));
        let how = pull(&server, name, &[(part.clone(), *n)], &mut |f| step((done as f32 + f * *n as f32) / total)).and_then(|all| {
            if all {
                std::fs::rename(&part, to)?;
            }
            Ok(all)
        });
        if !matches!(how, Ok(true)) {
            let _ = std::fs::remove_file(&part);
            return how;
        }
        done += n;
    }
    landed(db, id, from, &to, size as u64)?;
    // So it's also right without a connection. Asked for again when it's played, if this fails.
    let system: String = db.query_row("SELECT system FROM game WHERE id=?", [id], |r| r.get(0))?;
    let _ = crate::setup::fetch(&folder(db), &server, &system, || Ok(name.into()), &to.to_string_lossy());
    Ok(true)
}

/// Turns a game that was only on offer into one on this device.
fn landed(db: &mut Connection, id: u32, from: &str, to: &Path, size: u64) -> Result<()> {
    let path = to.to_str().context("This file's name can't be read")?;
    let modified = std::fs::metadata(to)?.modified().map_or(0, secs);
    let tx = db.transaction()?;
    // A scan may have met the new file first.
    tx.execute("DELETE FROM game WHERE path=? AND id<>?", params![path, id])?;
    tx.execute(
        "UPDATE game SET path=?,origin=?,local=1,state=0,size=?,modified=? WHERE id=?",
        params![path, from, size as i64, modified, id],
    )?;
    tx.commit()?;
    tag(db, 1, Some(id))?;
    Ok(())
}

/// Moves a game the player put here to the Recycle Bin: its file, or the folder that's its own.
fn discard(db: &Connection, id: u32, path: &str) -> Result<()> {
    let (at, data) = (Path::new(path), folder(db));
    let own = match whole::of(at) {
        // A shortcut's program can be anywhere, and stays.
        None if pc::runs(at) && ext(at) != "lnk" => pc::home(&data, path),
        own => own,
    };
    if at.exists() {
        let all = match own {
            Some(dir) => {
                anyhow::ensure!(roots(&data).iter().any(|r| dir != *r && dir.starts_with(r)), "Its folder isn't in one of yours, so delete it there yourself");
                let [a, b] = ends(&dir);
                let more: i64 = db.query_row("SELECT count(*) FROM game WHERE local=1 AND id<>? AND path>? AND path<?", params![id, a, b], |r| r.get(0))?;
                anyhow::ensure!(more == 0, "Other games are in its folder too, so delete it there yourself");
                vec![dir]
            }
            None => std::iter::once(at.to_path_buf()).chain(parts(at)).collect(),
        };
        crate::device::discard(&all)?;
    }
    hand_over(db, at)?;
    let kin: Vec<u32> = versions::family(db, id)?.into_iter().filter(|k| *k != id).collect();
    db.execute("DELETE FROM game WHERE id=?", [id])?;
    versions::settle_each(db, &kin)
}

/// Deletes a downloaded game's file, only while its source still has it. Saves are kept. Others go to the Recycle Bin.
pub fn remove(db: &Connection, id: u32) -> Result<()> {
    let (path, origin, size): (String, Option<String>, i64) = db.query_row(
        "SELECT path,origin,size FROM game WHERE id=? AND local=1 AND system<>'STEAM'",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let Some(origin) = origin else { return discard(db, id, &path) };
    if let Some(name) = server::id_in(&origin) {
        if whole::of(Path::new(&origin)).is_some() {
            return remove_whole(db, id, Path::new(&path), &origin, name);
        }
        let server = server::get(&folder(db)).context("Sign in to its server first, so you can get it back")?;
        server.has(name)?;
        std::fs::remove_file(&path).context("Couldn't delete its file")?;
        return gone(db, id, &origin, 0);
    }
    let there = std::fs::metadata(&origin).ok().filter(|m| m.len() as i64 == size);
    let there = there.context("Connect the drive it came from first, so you can get it back")?;
    let (here, away) = (parts(Path::new(&path)), Path::new(&origin).parent().unwrap_or(Path::new("")));
    for f in &here {
        let kept = f.file_name().and_then(|n| away.join(n).metadata().ok()).map(|m| m.len());
        anyhow::ensure!(kept == f.metadata().ok().map(|m| m.len()), "Part of it is missing where it came from, so it's kept");
    }
    std::fs::remove_file(&path).context("Couldn't delete its file")?;
    here.iter().for_each(|f| drop(std::fs::remove_file(f)));
    gone(db, id, &origin, there.modified().map_or(0, secs))
}

/// Puts a game back to being only on offer.
fn gone(db: &Connection, id: u32, origin: &str, modified: i64) -> Result<()> {
    db.execute("DELETE FROM game WHERE path=? AND id<>?", params![origin, id])?;
    db.execute("UPDATE game SET path=?,origin=NULL,local=0,modified=? WHERE id=?", params![origin, modified, id])?;
    versions::settle_one(db, id)?;
    Ok(())
}

/// Nothing for games too big for a cartridge, which go by name.
fn hashes(path: &Path) -> Result<Vec<String>> {
    if std::fs::metadata(path)?.len() > 64 << 20 {
        return Ok(vec![]);
    }
    let data = std::fs::read(path)?;
    let hex = |b: &[u8]| Sha1::digest(b).iter().map(|b| format!("{b:02X}")).collect::<String>();
    let mut out = vec![hex(&data)];
    // Databases list some dumps without the header a copier or emulator added.
    if data.starts_with(b"NES\x1a") {
        out.push(hex(&data[16..]));
    } else if data.len() % 1024 == 512 {
        out.push(hex(&data[512..]));
    }
    Ok(out)
}

/// Tags up to `n` waiting games, or just `only`; returns how many it got through. Games on a server come with
/// their hash; ones still in a source folder are known by name alone: reading a million files over a network to hash them would take days.
pub fn tag(db: &mut Connection, n: usize, only: Option<u32>) -> Result<usize> {
    let todo: Vec<(u32, String, String, bool)> = db
        .prepare_cached("SELECT id,path,system,local FROM game WHERE state=0 AND (?2 IS NULL OR id=?2) LIMIT ?1")?
        .query_map(params![n as i64, only], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    // Read outside the transaction, so a slow drive doesn't hold up the library.
    let read: Vec<_> = todo
        .iter()
        .map(|(_, p, sys, local)| if let Some((_, sum)) = server::id_in(p).and_then(|id| id.split_once('-')).filter(|id| !["FOLDER", "PART"].contains(&id.0)) {
            vec![sum.to_uppercase()]
        } else if *local && sys != pc::ID { hashes(Path::new(p)).unwrap_or_default() } else { vec![] })
        .collect();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut kin = Vec::new();
    for g in &todo {
        kin.extend(versions::family(&tx, g.0)?);
    }
    for ((id, path, sys, _), sums) in todo.iter().zip(read) {
        const COLS: &str = "SELECT name,genre,developer,publisher,year,players,art,system FROM known";
        type Known = (String, [Option<String>; 3], Option<i64>, Option<String>, Option<String>, String);
        let row = |r: &rusqlite::Row| -> rusqlite::Result<Known> {
            Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?], r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
        };
        let mut hit = None;
        for sum in &sums {
            hit = tx.prepare_cached(&format!("{COLS} WHERE sha1=?"))?.query_row([sum], row).optional()?;
            if hit.is_some() {
                break;
            }
        }
        let mut state = 1;
        if hit.is_none() {
            state = 2;
            let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            hit = tx
                .prepare_cached(&format!("{COLS} WHERE system=? AND name=? LIMIT 1"))?
                .query_row([sys.as_str(), stem], row)
                .optional()?;
        }
        let sum = sums.first();
        if let Some((name, [genre, developer, publisher], year, players, art, system)) = hit {
            let (title, edition) = split_name(&name);
            tx.prepare_cached(
                "UPDATE game SET title=?,sort=?,edition=?,genre=?,developer=?,publisher=?,year=?,players=?,
                art=COALESCE(art,?),system=?,sha1=?,state=? WHERE id=?",
            )?
            .execute(params![
                title, sort_key(&title), edition, genre, developer, publisher, year, players, art, system, sum, state, id
            ])?;
        } else {
            // A system without a list of known releases: covers go by the same names good dumps do.
            let listed: bool =
                tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM known WHERE system=?)")?.query_row([sys], |r| r.get(0))?;
            let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let art = system(sys)
                .filter(|s| !listed && stem.contains('(') && !s.art.is_empty())
                .map(|s| format!("{}/{}", s.art, art_name(stem)));
            tx.prepare_cached("UPDATE game SET sha1=?,state=3,art=COALESCE(art,?) WHERE id=?")?
                .execute(params![sum, art, id])?;
        }
        guide::fit(&tx, *id)?;
    }
    // A better name can move a game from one set of versions to another.
    versions::settle_each(&tx, &kin)?;
    tx.commit()?;
    Ok(todo.len())
}

/// Loads the libretro hash databases (clrmamepro) that games are recognised by. `dir` holds `nes.dat`,
/// `nes-genre.dat`, `nes-art.json` and so on.
pub fn load_known(db: &mut Connection, dir: &Path) -> Result<usize> {
    let tx = db.transaction()?;
    let mut n = 0;
    for s in SYSTEMS {
        let low = s.id.to_lowercase();
        let read = |f: String| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        let mut extra: HashMap<String, HashMap<&str, String>> = HashMap::new();
        for (file, key) in [
            ("genre", "genre"),
            ("developer", "developer"),
            ("publisher", "publisher"),
            ("releaseyear", "releaseyear"),
            ("maxusers", "users"),
        ] {
            let mut value = None;
            for line in read(format!("{low}-{file}.dat")).lines().map(str::trim) {
                if let Some(v) = line.strip_prefix(key).filter(|v| v.starts_with(' ')) {
                    value = Some(v.trim().trim_matches('"').to_string());
                } else if let (Some(crc), Some(v)) = (field(line, "crc"), value.take()) {
                    extra.entry(crc.to_uppercase()).or_default().insert(key, v);
                }
            }
        }
        let art: serde_json::Value = serde_json::from_str(&read(format!("{low}-art.json"))).unwrap_or_default();
        let art: std::collections::HashSet<&str> = art["tree"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["path"].as_str()?.strip_prefix("Named_Boxarts/")?.strip_suffix(".png"))
            .collect();
        // A release without its own cover borrows one from another region, American if there is one.
        let mut alike: HashMap<String, &str> = HashMap::new();
        for a in art.iter().filter(|a| !a.contains('[')) {
            let best = alike.entry(sort_key(&split_name(a).0)).or_insert(a);
            if (!a.contains("(USA"), *a) < (!best.contains("(USA"), *best) {
                *best = a;
            }
        }
        let mut name = String::new();
        for line in read(format!("{low}.dat")).lines().map(str::trim) {
            if let Some(v) = line.strip_prefix("name ") {
                name = v.trim().trim_matches('"').to_string();
            } else if let Some(sha) = line.strip_prefix("rom ").and_then(|l| field(l, "sha1")) {
                let more = field(line, "crc").and_then(|c| extra.get(&c.to_uppercase()));
                let get = |k| more.and_then(|m| m.get(k));
                let safe = art_name(&name);
                let own = art.get(safe.as_str()).copied();
                let url = own.or_else(|| alike.get(&sort_key(&split_name(&safe).0)).copied()).map(|a| format!("{}/{a}", s.art));
                let year = get("releaseyear").and_then(|y| y.parse::<i64>().ok());
                tx.prepare_cached("INSERT OR REPLACE INTO known VALUES(?,?,?,?,?,?,?,?,?,NULL)")?.execute(params![
                    sha.to_uppercase(), s.id, name, get("genre").map(|g| genre(g)), get("developer"), get("publisher"), year,
                    get("users"), url
                ])?;
                n += 1;
            }
        }
    }
    tx.commit()?;
    let descriptions = dir.join("openvgdb.sqlite");
    if descriptions.exists() {
        db.execute("ATTACH ? AS vg", [descriptions.to_string_lossy()])?;
        db.execute_batch(
            "CREATE TEMP TABLE told AS SELECT upper(o.romHashSHA1) sha1, max(r.releaseDescription) said
                FROM vg.ROMs o JOIN vg.RELEASES r ON r.romID=o.romID
                WHERE r.releaseDescription<>'' AND o.romHashSHA1<>'' GROUP BY 1;
            CREATE INDEX told_sha1 ON told(sha1);
            UPDATE known SET summary=(SELECT said FROM told WHERE told.sha1=known.sha1);
            DROP TABLE told;",
        )?;
        db.execute("DETACH vg", [])?;
    }
    Ok(n)
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut parts = line.split_whitespace();
    parts.find(|p| *p == key)?;
    parts.next()
}

/// Stars there run lower than Steam's percentages, so they're raised to compare.
pub const BACKLOGGD: i64 = 10;

/// Words every game's edition again, but for those named by the guide or by their folder.
pub fn edit(db: &Connection) -> Result<()> {
    let mut q = db.prepare("SELECT g.id,g.path,g.edition,k.name FROM game g LEFT JOIN known k ON k.sha1=g.sha1 WHERE g.system NOT IN ('STEAM','PC','ARC','NEOGEO')
        AND g.path NOT GLOB '*_v[0-9]*'")?;
    let mut set = db.prepare("UPDATE game SET edition=? WHERE id=?")?;
    let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    for (id, path, was, name) in all.collect::<Result<Vec<(i64, String, Option<String>, Option<String>)>, _>>()? {
        let now = name.map_or_else(|| versions::edition_of(&path), |n| split_name(&n).1);
        if now != was {
            set.execute(params![now, id])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Puts small files in the Recycle Bin, so it's only run when asked for.
    #[test]
    #[ignore]
    fn uninstalling_takes_a_game_and_nothing_else() {
        let top = std::env::temp_dir().join(format!("deck-uninstall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let (data, games) = (top.join("data"), top.join("games"));
        let write = |rel: &str| {
            let at = whole::join(&games, rel);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(&at, rel).unwrap();
            at
        };
        let (rom, save, other) = (write("A Game.nds"), write("A Game.sav"), write("Another.nds"));
        let (port, data_of) = (write("Some Port/game.exe"), write("Some Port/data/x.bin"));
        let mut db = crate::db::open(&data).unwrap();
        db.execute("DELETE FROM folder", []).unwrap();
        add_folder(&db, &games, true).unwrap();
        scan(&mut db, &[games.clone()], &[]).unwrap();
        let id = |p: &Path| db.query_row("SELECT id FROM game WHERE path=?", [p.to_str()], |r| r.get::<_, u32>(0));
        remove(&db, id(&rom).unwrap()).unwrap();
        assert!(!rom.exists() && save.exists() && other.exists() && port.exists());
        assert!(id(&rom).is_err() && id(&other).is_ok());
        if cfg!(windows) {
            remove(&db, id(&port).unwrap()).unwrap();
            assert!(!data_of.exists() && games.exists() && other.exists());
        }
        drop(db);
        let _ = std::fs::remove_dir_all(&top);
    }
}
