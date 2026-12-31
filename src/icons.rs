//! A picture of each system's console, for the Platforms row. Where they're from is in `assets/systems/CREDITS.txt`.

macro_rules! icons {
    ($($id:literal)*) => {
        /// The picture for a system, or a plain console for one without.
        pub fn of(system: &str) -> &'static [u8] {
            match system {
                $($id => include_bytes!(concat!("../assets/systems/", $id, ".webp")),)*
                _ => include_bytes!("../assets/systems/ANY.webp"),
            }
        }
    };
}

icons! {
    "A26" "A52" "A78" "A800" "JAG" "LYNX" "ST" "GB" "GBA" "GBC" "GEN" "GW" "NES" "FDS" "PCE" "PCECD" "SGX" "PCFX"
    "SNES" "SMS" "GG" "SG" "32X" "SCD" "N64" "VB" "PKMN" "NDS" "3DS" "GC" "WII" "WIIU" "SWITCH" "SWITCH2"
    "PS1" "PS2" "PS3" "PSP" "DC" "SAT" "XBOX" "X360" "ARC" "NEOGEO" "NGCD" "NGP" "NGPC" "WS" "WSC" "3DO" "CDI" "COL"
    "O2" "INTV" "VEC" "SV" "C64" "AMI" "ZX" "CPC" "MSX" "X68" "PC98" "PC88" "DOS" "PC"
}
