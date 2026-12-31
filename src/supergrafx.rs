//! Turns a place made on the SuperGrafx core Deck once used into one for the core it and Novel now share. Both come from
//! Mednafen and stop at the same line of the screen, so nearly all of it only has other names or is plain copying.
//! Novel has the same in its `superGrafx.ts`.
use std::collections::HashMap;

/// Fields to copy, those with another name there as `new<old`, and what the old core doesn't keep as `name:hex`.
const VDC: &str = "in_exhsync:00 in_exvsync:00 sat_dma_counter:00000000 select MAWR MARR CR CR_cache<CR RCR BXR BYR MWR HSR HDR VSR \
    VDR VCR DCR SOUR DESR LENR SATB VDMA_CycleCounter:00000000 RCRCount pending_read:00 pending_read_addr<MARR \
    read_buffer write_latch pending_write:00 pending_write_addr<MAWR pending_write_latch:0000 status SAT VRAM \
    DMAReadBuffer DMAReadWrite DMARunning DMAPending:00 SATBPending burst_mode BG_YOffset BG_XOffset HSW_cache:03000000 \
    HDS_cache:05000000 HDW_cache:27000000 HDE_cache:06000000 VDS_cache VSW_cache VDW_cache VCR_cache MWR_cache<MWR \
    BG_YMoo<BG_YOffset NeedRCRInc:00 NeedVBIRQTest:01 NeedSATDMATest:00 NeedBGYInc:01 HPhase:06000000 VPhase:02000000 \
    HPhaseCounter:06000000 VPhaseCounter:04000000 sprite_cg_fetch_counter:00000000 mystery_counter:00000000 \
    mystery_phase:00 active_sprites:00000000";
const SOUND: &str = "counter frequency control balance waveform waveform_index dda noisectrl noisecount lfsr vl";
/// A pad with nothing held. The game reads it again before it looks.
const PAD: &str = "SEL:00 CLR:00 buttons:0000 AVPad6Which:00";

/// What each section is called now and there, and its fields.
const SECTIONS: [(&str, &str, &str); 20] = [
    ("MAIN", "MAIN", "BaseRAM PCE_TimestampBase:0000000000000000"),
    ("CPU", "CPU", "PC A P IFlagSample:00000000 X Y S IRQSample:00000000 IRQlow IRQMask MPR speed:01 timer_inreload:00 timer_status \
     timer_value timer_load timer_div:17070000 IBM IBM_SRC IBM_DEST IBM_LENGTH IBM_ALTERNATE next_event:12000000 \
     next_user_event:12000000 IODataBuffer:00"),
    ("VCE", "VCE", "VCECR ws_counter:00000000 ctaddress color_table clock_divider:00000000 child_event:0600000006000000 \
     scanline:01010000 pixel_offset:e2070000 hblank_counter:62040000 vblank_counter:2a0f0000 hblank:00 vblank:00 \
     NeedSLReset:00"),
    ("VPC", "VPC", "priority winwidths st_mode window_counter:2e0000002d040000"),
    ("VDC", "VDC0", VDC),
    ("VDCB", "VDC1", VDC),
    ("SCH0", "SCH0", SOUND),
    ("SCH1", "SCH1", SOUND),
    ("SCH2", "SCH2", SOUND),
    ("SCH3", "SCH3", SOUND),
    ("SCH4", "SCH4", SOUND),
    ("SCH5", "SCH5", SOUND),
    ("PSG", "PSG", "select globalbalance lfofreq lfoctrl vol_update_counter vol_update_which vol_update_vllatch vol_pending"),
    ("JOY", "JOY", "read_index"),
    ("JOY0", "", PAD),
    ("JOY1", "", PAD),
    ("JOY2", "", PAD),
    ("JOY3", "", PAD),
    ("JOY4", "", PAD),
    ("HuC", "HuC", "SaveRAM HuCSF2Latch"),
];

fn read(state: &[u8]) -> Option<HashMap<String, &[u8]>> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut all = HashMap::new();
    let mut rest = state.get(32..)?;
    while rest.len() >= 36 {
        let section = text(rest[..32].split(|b| *b == 0).next()?);
        let size = u32::from_le_bytes(rest[32..36].try_into().ok()?) as usize;
        let Some(mut fields) = rest.get(36..36 + size).filter(|_| !section.is_empty()) else { break };
        rest = &rest[36 + size..];
        while let Some((&n, after)) = fields.split_first() {
            let (name, after) = after.split_at_checked(n as usize)?;
            let (size, after) = after.split_first_chunk::<4>()?;
            let (value, after) = after.split_at_checked(u32::from_le_bytes(*size) as usize)?;
            all.insert(format!("{section}.{}", text(name)), value);
            fields = after;
        }
    }
    Some(all)
}

/// The same place for the core in use now, or nothing when it isn't one of the old core's.
pub fn current(state: &[u8]) -> Option<Vec<u8>> {
    let was = read(state).filter(|_| state.starts_with(b"MDFNSVST"))?;
    if !was.contains_key("VDC1.VRAM") || !was.contains_key("VPC.st_mode") {
        return None;
    }
    let mut out = [0; 32];
    out[..8].copy_from_slice(b"MDFNSVST");
    out[16..20].copy_from_slice(&0x3a3u32.to_le_bytes());
    let mut out = out.to_vec();
    for (section, from, fields) in SECTIONS {
        let start = out.len();
        out.extend(section.as_bytes());
        out.resize(start + 36, 0);
        for field in fields.split(' ') {
            let (name, value) = if let Some((name, hex)) = field.split_once(':') {
                let byte = |i| u8::from_str_radix(&hex[i..i + 2], 16);
                (name, (0..hex.len()).step_by(2).map(byte).collect::<Result<_, _>>().ok()?)
            } else {
                let (name, old) = field.split_once('<').unwrap_or((field, field));
                (name, was.get(&format!("{from}.{old}"))?.to_vec())
            };
            out.push(name.len() as u8);
            out.extend(name.as_bytes());
            out.extend((value.len() as u32).to_le_bytes());
            out.extend(value);
        }
        let size = (out.len() - start - 36) as u32;
        out[start + 32..start + 36].copy_from_slice(&size.to_le_bytes());
    }
    let size = out.len() as u32;
    out[20..24].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place as the old core left it, with every field holding its own name.
    fn old() -> Vec<u8> {
        let mut out = b"MDFNSVST".to_vec();
        out.resize(32, 0);
        for (_, from, fields) in SECTIONS.iter().filter(|s| !s.1.is_empty()) {
            let mut body = Vec::new();
            let kept = fields.split(' ').filter(|f| !f.contains(':')).map(|f| f.split_once('<').map_or(f, |f| f.1));
            for name in kept.chain((*from == "VDC1").then_some("extra")) {
                body.push(name.len() as u8);
                body.extend(name.as_bytes());
                body.extend((name.len() as u32).to_le_bytes());
                body.extend(name.as_bytes());
            }
            let start = out.len();
            out.extend(from.as_bytes());
            out.resize(start + 32, 0);
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
        }
        out
    }

    #[test]
    fn an_old_place_becomes_one_for_the_shared_core() {
        let new = current(&old()).unwrap();
        assert_eq!(u32::from_le_bytes(new[20..24].try_into().unwrap()) as usize, new.len());
        let has = read(&new).unwrap();
        assert_eq!(has["VDC.VRAM"], b"VRAM");
        assert_eq!(has["VDCB.CR_cache"], b"CR");
        assert_eq!(has["VDCB.HSW_cache"], [3, 0, 0, 0]);
        // One that's right already is left alone, and so is anything else.
        assert!(current(&new).is_none());
        assert!(current(b"MDFNSVST").is_none());
        assert!(current(&old()[..200]).is_none());
    }
}
