//! Sensor and lighting settings of one profile. The Air's record has 78 bytes
//! and the Ultra's 63; what both have is in the same places.
//!
//! Only the known fields can be changed; everything else stays as it was read.

use anyhow::{Result, ensure};

use crate::hid::Model;
use crate::protocol::{SETTINGS_LEN, check_block, set_checksum};
use crate::ultra;

pub const STAGES: usize = 5;
pub const DPI_MIN: u16 = 50;
/// Of the Air; see `Settings::dpi_max`.
pub const DPI_MAX: u16 = 19_000;
/// This and the speed are from the Kain 120, which has the same record.
const ULTRA_DPI_MAX: u16 = 16_000;
pub const DPI_STEP: u16 = 50;
/// Times per second that the mouse reports its position, by stored value.
pub const RATES: [u16; 4] = [125, 250, 500, 1000];
/// Of the Air; see `Settings::max_speed`.
pub const MAX_SPEED: u8 = 8;
const ULTRA_MAX_SPEED: u8 = 11;
pub const MAX_IDLE_MINUTES: u8 = 30;
/// Where each light of the Air is, by its place in the record. The first and
/// the last one stored don't light up anything.
pub const LIGHTS: [(usize, &str); 5] = [
    (1, "Wheel"),
    (2, "Top left"),
    (3, "Top right"),
    (4, "Bottom left"),
    (5, "Bottom right"),
];

/// Only the effects in `ULTRA_MANY_COLOURS` show more than the first one.
const ULTRA_LIGHTS: [(usize, &str); 3] = [(0, "Colour 1"), (1, "Colour 2"), (2, "Colour 3")];
const ULTRA_MANY_COLOURS: [u8; 2] = [9, 10];

/// What the lights do, by stored value.
pub const EFFECTS: [(u8, &str); 8] = [
    (1, "Steady"),
    (2, "Blink"),
    (3, "Breathing"),
    (4, "Heartbeat"),
    (5, "Photon"),
    (9, "AIMO"),
    (10, "Colour wave"),
    (19, "Battery level"),
];
const ULTRA_EFFECTS: [(u8, &str); 6] = [
    (1, "Steady"),
    (2, "Blink"),
    (3, "Breathing"),
    (4, "Heartbeat"),
    (9, "AIMO"),
    (10, "Colour wave"),
];
/// These choose the colours by themselves.
const OWN_COLOURS: [u8; 3] = [9, 10, 19];
pub const STAY_ON: u8 = 255;
/// What the lights do once the mouse has not been used for a while.
pub const IDLE_EFFECTS: [(u8, &str); 7] = [
    (STAY_ON, "No change"),
    (0, "Turn off"),
    (1, "Steady"),
    (2, "Blink"),
    (3, "Breathing"),
    (4, "Heartbeat"),
    (10, "Colour wave"),
];

const ENABLED: usize = 5;
const STAGE: usize = 6;
const DPI: usize = 7;
/// Real mice hold the DPI values twice, probably for both directions.
const DPI_COPY: usize = 17;
const ANGLE_SNAPPING: usize = 27;
const RATE: usize = 29;
const EFFECT: usize = 30;
const SPEED: usize = 31;
const BRIGHTNESS: usize = 32;
const IDLE_MINUTES: usize = 33;
const IDLE_EFFECT: usize = 34;
/// Number, strength, red, green and blue for each light.
const LIGHT: usize = 36;
/// Red, green and blue of one more colour. It seems to be what the mouse shows
/// for a moment when it switches to the profile.
const SWITCH_COLOUR: usize = 73;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings(Vec<u8>);

impl Settings {
    pub fn new(data: Vec<u8>) -> Result<Self> {
        ensure!(
            [SETTINGS_LEN, ultra::SETTINGS_LEN].contains(&data.len()),
            "not a settings record"
        );
        check_block(&data, 0x06, data[2])?;
        let new = Self(data);
        for i in 0..STAGES {
            let dpi = new.dpi(i);
            ensure!(
                (DPI_MIN..=new.dpi_max()).contains(&dpi) && dpi.is_multiple_of(DPI_STEP),
                "stage {} has an impossible DPI, {dpi}",
                i + 1
            );
        }
        ensure!(
            new.0[ENABLED] < 1 << STAGES
                && usize::from(new.0[STAGE]) < STAGES
                && new.enabled(new.stage()),
            "the selected DPI stage is turned off"
        );
        ensure!(
            usize::from(new.0[RATE]) < RATES.len(),
            "unknown polling rate"
        );
        Ok(new)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn model(&self) -> Model {
        if self.0.len() == SETTINGS_LEN {
            Model::Air
        } else {
            Model::Ultra
        }
    }

    pub fn dpi_max(&self) -> u16 {
        match self.model() {
            Model::Air => DPI_MAX,
            Model::Ultra => ULTRA_DPI_MAX,
        }
    }

    pub fn max_speed(&self) -> u8 {
        match self.model() {
            Model::Air => MAX_SPEED,
            Model::Ultra => ULTRA_MAX_SPEED,
        }
    }

    /// The lights whose colour shows with the effect in use, with their place in
    /// the record.
    pub fn lights(&self) -> &'static [(usize, &'static str)] {
        match self.model() {
            Model::Air => &LIGHTS,
            Model::Ultra if ULTRA_MANY_COLOURS.contains(&self.effect()) => &ULTRA_LIGHTS,
            Model::Ultra => &ULTRA_LIGHTS[..1],
        }
    }

    pub fn effects(&self) -> &'static [(u8, &'static str)] {
        match self.model() {
            Model::Air => &EFFECTS,
            Model::Ultra => &ULTRA_EFFECTS,
        }
    }

    /// How much DPI one step of the stored number is.
    fn dpi_unit(&self) -> u16 {
        match self.model() {
            Model::Air => 1,
            Model::Ultra => DPI_STEP,
        }
    }

    fn set(&mut self, at: usize, value: u8) {
        self.0[at] = value;
        set_checksum(&mut self.0);
    }

    pub fn dpi(&self, stage: usize) -> u16 {
        let at = DPI + 2 * stage;
        let stored = u16::from_le_bytes([self.0[at], self.0[at + 1]]);
        stored.saturating_mul(self.dpi_unit())
    }

    /// Rounds to what the sensor can do.
    pub fn set_dpi(&mut self, stage: usize, dpi: u16) {
        let steps = (dpi.clamp(DPI_MIN, self.dpi_max()) + DPI_STEP / 2) / DPI_STEP;
        let value = (steps * DPI_STEP / self.dpi_unit()).to_le_bytes();
        // The published notes describe the second copy as unused and zero.
        let copied = self.0[DPI_COPY..DPI_COPY + 2 * STAGES] != [0; 2 * STAGES];
        let places = if copied { &[DPI, DPI_COPY][..] } else { &[DPI] };
        for start in places {
            let at = start + 2 * stage;
            self.0[at..at + 2].copy_from_slice(&value);
        }
        set_checksum(&mut self.0);
    }

    pub fn stage(&self) -> usize {
        self.0[STAGE].into()
    }

    /// Also turns the stage on.
    pub fn select_stage(&mut self, stage: usize) {
        self.0[ENABLED] |= 1 << stage;
        self.set(STAGE, stage as u8);
    }

    pub fn enabled(&self, stage: usize) -> bool {
        self.0[ENABLED] & 1 << stage != 0
    }

    /// Whether the DPI buttons stop at this stage. One stage always stays on.
    pub fn enable(&mut self, stage: usize, on: bool) {
        let mask = self.0[ENABLED] & !(1 << stage) | u8::from(on) << stage;
        if mask == 0 {
            return;
        }
        self.set(ENABLED, mask);
        if !self.enabled(self.stage()) {
            self.set(STAGE, mask.trailing_zeros() as u8);
        }
    }

    pub fn angle_snapping(&self) -> bool {
        self.0[ANGLE_SNAPPING] != 0
    }

    pub fn set_angle_snapping(&mut self, on: bool) {
        self.set(ANGLE_SNAPPING, on.into());
    }

    /// Index in `RATES`.
    pub fn rate(&self) -> usize {
        self.0[RATE].into()
    }

    pub fn set_rate(&mut self, rate: usize) {
        self.set(RATE, rate.min(RATES.len() - 1) as u8);
    }

    pub fn effect(&self) -> u8 {
        self.0[EFFECT]
    }

    pub fn set_effect(&mut self, effect: u8) {
        self.set(EFFECT, effect);
    }

    pub fn speed(&self) -> u8 {
        self.0[SPEED]
    }

    pub fn set_speed(&mut self, speed: u8) {
        self.set(SPEED, speed.clamp(1, self.max_speed()));
    }

    pub fn brightness(&self) -> u8 {
        self.0[BRIGHTNESS]
    }

    pub fn set_brightness(&mut self, brightness: u8) {
        self.set(BRIGHTNESS, brightness);
    }

    pub fn idle_minutes(&self) -> u8 {
        self.0[IDLE_MINUTES]
    }

    pub fn set_idle_minutes(&mut self, minutes: u8) {
        self.set(IDLE_MINUTES, minutes.clamp(1, MAX_IDLE_MINUTES));
    }

    pub fn idle_effect(&self) -> u8 {
        self.0[IDLE_EFFECT]
    }

    pub fn set_idle_effect(&mut self, effect: u8) {
        self.set(IDLE_EFFECT, effect);
    }

    /// Red, green and blue.
    pub fn light(&self, light: usize) -> [u8; 3] {
        let at = LIGHT + 5 * light + 2;
        [self.0[at], self.0[at + 1], self.0[at + 2]]
    }

    /// Everything before the lighting: DPI, angle snapping and report rate.
    pub fn copy_sensor(&mut self, from: &Self) {
        self.copy(from, ENABLED..EFFECT);
    }

    pub fn copy_lights(&mut self, from: &Self) {
        self.copy(from, EFFECT..self.0.len() - 2);
    }

    fn copy(&mut self, from: &Self, part: std::ops::Range<usize>) {
        self.0[part.clone()].copy_from_slice(&from.0[part]);
        set_checksum(&mut self.0);
    }

    /// The colour that most of the lights have, or else the wheel's. `None` if
    /// the lights are off or choose their colours by themselves.
    pub fn main_colour(&self) -> Option<[u8; 3]> {
        if self.brightness() == 0 || self.effect() == 0 || OWN_COLOURS.contains(&self.effect()) {
            return None;
        }
        self.common_colour()
    }

    fn common_colour(&self) -> Option<[u8; 3]> {
        let lit: Vec<_> = self
            .lights()
            .iter()
            .map(|&(light, _)| self.light(light))
            .filter(|rgb| *rgb != [0; 3])
            .collect();
        let shared = lit
            .iter()
            .find(|rgb| lit.iter().filter(|other| other == rgb).count() * 2 > lit.len());
        shared.or(lit.first()).copied()
    }

    /// Also keeps the colour for switching in line with the lights.
    pub fn set_light(&mut self, light: usize, rgb: [u8; 3]) {
        let at = LIGHT + 5 * light + 1;
        self.0[at] = 0xff;
        self.0[at + 1..at + 4].copy_from_slice(&rgb);
        if self.model() == Model::Ultra {
            // A number in Swarm's palette, or this for any other colour.
            self.0[at - 1] = 0xff;
        }
        if self.model() == Model::Air
            && let Some(common) = self.common_colour()
        {
            self.0[SWITCH_COLOUR..SWITCH_COLOUR + 3].copy_from_slice(&common);
        }
        set_checksum(&mut self.0);
    }
}

/// Puts the changes from `old` to `new` on top of `now`, because the mouse's
/// own buttons change the DPI stage and the brightness too.
pub fn merge(now: &[u8], old: &[u8], new: &[u8]) -> Result<Settings> {
    ensure!(
        [now, old, new].iter().all(|r| r.len() == now.len())
            && now.len() > STAGE
            && now[2] == new[2],
        "not settings of the same profile"
    );
    let mut merged = now.to_vec();
    for i in 0..now.len() {
        if new[i] != old[i] {
            merged[i] = new[i];
        }
    }
    // The mouse may have moved to a stage that was turned off here.
    if merged[ENABLED] & 1u8.checked_shl(merged[STAGE].into()).unwrap_or(0) == 0 {
        merged[STAGE] = new[STAGE];
    }
    set_checksum(&mut merged);
    Settings::new(merged)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Read from a real 1e7d:2cb2.
    pub const REAL: &str = "064e0400001f0190012003b0044006800c90012003b0044006800c0000030106ff05ff0001ff00ff0002fff6ff3903fff6ff3904fff6ff3905fff6ff3906fff6ff3907000000000164f6ff39871b";

    pub fn real() -> Vec<u8> {
        crate::backup::Hex::try_from(REAL.to_owned()).unwrap().0
    }

    fn differing(a: &[u8], b: &[u8]) -> Vec<usize> {
        (0..SETTINGS_LEN - 2).filter(|&i| a[i] != b[i]).collect()
    }

    #[test]
    fn reads_a_real_record() {
        let s = Settings::new(real()).unwrap();
        let dpi: Vec<u16> = (0..STAGES).map(|i| s.dpi(i)).collect();
        assert_eq!(dpi, [400, 800, 1200, 1600, 3200]);
        assert_eq!((s.stage(), RATES[s.rate()]), (1, 1000));
        assert!((0..STAGES).all(|i| s.enabled(i)) && !s.angle_snapping());
        assert_eq!((s.effect(), s.speed(), s.brightness()), (1, 6, 255));
        assert_eq!((s.idle_minutes(), s.idle_effect()), (5, STAY_ON));
        assert_eq!(s.light(0), [0, 255, 0]);
        assert_eq!(s.light(5), [0xf6, 0xff, 0x39]);
    }

    /// Profile 3 of a real 1e7d:2dd2.
    pub const ULTRA: &str = "063f0206061f0208001000180020004000080010001800200040000000030306\
        ff0f0000ffff0000ffffff00ff3201ffff000088000000000000000000610b";

    #[test]
    fn reads_and_changes_a_record_of_the_ultra() {
        let real = crate::backup::Hex::try_from(ULTRA.to_owned()).unwrap().0;
        let mut s = Settings::new(real.clone()).unwrap();
        assert_eq!(s.model(), Model::Ultra);
        let dpi: Vec<u16> = (0..STAGES).map(|i| s.dpi(i)).collect();
        assert_eq!(dpi, [400, 800, 1200, 1600, 3200]);
        assert_eq!((s.stage(), RATES[s.rate()], s.effect()), (2, 1000, 3));
        assert_eq!(
            [0, 1, 2].map(|i| s.light(i)),
            [[0, 0, 255], [0, 255, 0x32], [255, 0, 0]]
        );
        assert_eq!(s.main_colour(), Some([0, 0, 255]));

        assert_eq!(s.lights().len(), 1);
        for (effect, lights) in [(9, 3), (10, 3), (1, 1)] {
            s.set_effect(effect);
            assert_eq!(s.lights().len(), lights);
        }
        // The other two are the same, but this effect doesn't show them.
        s.set_light(1, [9, 9, 9]);
        s.set_light(2, [9, 9, 9]);
        assert_eq!(s.main_colour(), Some([0, 0, 255]));

        let mut s = Settings::new(real.clone()).unwrap();
        s.set_dpi(0, 60_000);
        assert_eq!(s.dpi(0), 16_000);
        s.set_dpi(0, 400);
        assert_eq!(s.bytes(), real);
        s.set_light(2, [1, 2, 3]);
        let changed: Vec<_> = (0..61).filter(|&i| s.bytes()[i] != real[i]).collect();
        assert_eq!(changed, [46, 48, 49, 50]);
        let merged = merge(&real, &real, s.bytes()).unwrap();
        assert_eq!(merged, s);
        assert!(merge(&real, &real, &super::tests::real()).is_err());
    }

    #[test]
    fn changes_only_the_bytes_of_each_field() {
        let check = |change: fn(&mut Settings), expected: &[usize]| {
            let mut s = Settings::new(real()).unwrap();
            change(&mut s);
            assert_eq!(differing(s.bytes(), &real()), expected);
            // Still valid, so also the checksum.
            Settings::new(s.bytes().to_vec()).unwrap();
        };
        check(|s| s.set_dpi(2, 1000), &[11, 12, 21, 22]);
        check(|s| s.select_stage(3), &[6]);
        check(|s| s.enable(4, false), &[5]);
        check(|s| s.set_angle_snapping(true), &[27]);
        check(|s| s.set_rate(0), &[29]);
        check(|s| s.set_effect(9), &[30]);
        check(|s| s.set_speed(200), &[31]);
        check(|s| s.set_brightness(3), &[32]);
        check(|s| s.set_idle_minutes(0), &[33]);
        check(|s| s.set_idle_effect(0), &[34]);
        check(|s| s.set_light(5, [1, 2, 3]), &[63, 64, 65]);
    }

    #[test]
    fn leaves_an_unused_dpi_copy_empty() {
        let mut data = real();
        data[17..27].fill(0);
        set_checksum(&mut data);
        let mut s = Settings::new(data).unwrap();
        s.set_dpi(0, 600);
        assert_eq!(s.dpi(0), 600);
        assert_eq!(s.bytes()[17..27], [0; 10]);
    }

    #[test]
    fn rounds_dpi_to_the_sensors_steps() {
        let mut s = Settings::new(real()).unwrap();
        for (asked, set) in [(0, 50), (824, 800), (825, 850), (u16::MAX, 19_000)] {
            s.set_dpi(0, asked);
            assert_eq!(s.dpi(0), set);
        }
    }

    #[test]
    fn keeps_one_stage_on_and_selected() {
        let mut s = Settings::new(real()).unwrap();
        s.enable(1, false);
        assert_eq!(s.stage(), 0);
        for i in 0..STAGES {
            s.enable(i, false);
        }
        assert_eq!((s.stage(), s.enabled(4)), (4, true));
        s.select_stage(2);
        assert!(s.enabled(2) && s.enabled(4));
    }

    #[test]
    fn merges_changes_made_with_the_mouses_buttons() {
        let old = Settings::new(real()).unwrap();
        let mut now = old.clone();
        now.select_stage(4);
        let mut new = old.clone();
        new.set_dpi(0, 450);
        let merged = merge(now.bytes(), old.bytes(), new.bytes()).unwrap();
        assert_eq!((merged.stage(), merged.dpi(0)), (4, 450));
        // The stage in use was turned off here.
        new.enable(4, false);
        let merged = merge(now.bytes(), old.bytes(), new.bytes()).unwrap();
        assert_eq!((merged.stage(), merged.enabled(4)), (1, false));
    }

    #[test]
    fn refuses_impossible_settings() {
        for (at, value) in [(7, 0), (5, 0), (6, 7), (29, 9), (0, 7)] {
            let mut data = real();
            data[at] = value;
            set_checksum(&mut data);
            assert!(Settings::new(data).is_err(), "byte {at}");
        }
        let mut data = real();
        data[40] ^= 1;
        assert!(Settings::new(data).is_err());
        assert!(Settings::new(Vec::new()).is_err());
    }

    #[test]
    fn the_colour_for_switching_follows_the_lights() {
        let mut s = Settings::new(real()).unwrap();
        assert_eq!(s.bytes()[71..76], [1, 0x64, 0xf6, 0xff, 0x39]);
        for (light, _) in LIGHTS {
            s.set_light(light, [255; 3]);
        }
        assert_eq!(s.bytes()[71..76], [1, 0x64, 255, 255, 255]);
        s.set_light(2, [9, 0, 0]);
        assert_eq!(s.bytes()[73..76], [255; 3], "most are still white");
    }

    #[test]
    fn finds_the_main_colour() {
        let mut s = Settings::new(real()).unwrap();
        for (light, _) in LIGHTS {
            s.set_light(light, [light as u8, 0, 0]);
        }
        assert_eq!(s.main_colour(), Some([1, 0, 0]), "the wheel's");
        for light in 3..=5 {
            s.set_light(light, [0, 9, 0]);
        }
        assert_eq!(s.main_colour(), Some([0, 9, 0]), "the most common");
        for light in 2..=5 {
            s.set_light(light, [0; 3]);
        }
        assert_eq!(s.main_colour(), Some([1, 0, 0]), "the only one lit");
        s.set_light(1, [0; 3]);
        assert_eq!(s.main_colour(), None);
        s.set_light(1, [1, 0, 0]);
        s.set_effect(9);
        assert_eq!(s.main_colour(), None);
        s.set_effect(1);
        s.set_brightness(0);
        assert_eq!(s.main_colour(), None);
    }
}
