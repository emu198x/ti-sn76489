//! Texas Instruments SN76489 Programmable Sound Generator.
//!
//! Self-contained, with no external chip dependencies; pair-mate to
//! [`emu198x-ti-tms9918`](https://docs.rs/emu198x-ti-tms9918) for the TMS9918-family
//! machine stack.
//!
//! The SN76489 (and pin-compatible variants SN76489A, SN76494, NCR8496,
//! Sega PSG 315-5124) provides three square-wave tone channels and one
//! noise channel, each with independent 4-bit attenuation.
//!
//! Used by the Sega Master System, Game Gear, Mega Drive (as secondary
//! sound), ColecoVision, BBC Micro, SG-1000, Memotech MTX, Sord M5,
//! and many arcade boards.
//!
//! The chip is driven by a master clock (typically 3.579545 MHz NTSC)
//! divided by 16 internally. Each tone channel has a 10-bit period
//! register; the noise channel has a 3-bit mode register selecting
//! period and feedback type.
//!
//! Output is downsampled to 48 kHz mono. A Game Gear calls
//! [`Sn76489::enable_stereo`] to have its panning register applied and take
//! left and right separately.

#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::cast_precision_loss)]

use serde::{Deserialize, Serialize};

/// Output sample rate.
const SAMPLE_RATE: u32 = 48_000;

/// SN76489 Programmable Sound Generator.
#[derive(Serialize, Deserialize)]
pub struct Sn76489 {
    // Tone channels 0-2
    tone_period: [u16; 3],
    tone_counter: [u16; 3],
    tone_output: [bool; 3],
    tone_attenuation: [u8; 3],

    // Noise channel
    noise_mode: u8,
    noise_period: u16,
    noise_counter: u16,
    noise_shift: u16,
    noise_levels: NoiseLevels,
    noise_attenuation: u8,
    /// True for white noise (XOR feedback), false for periodic noise.
    noise_white: bool,
    /// Noise LFSR variant (width + taps) — set at construction, never by writes.
    noise_lfsr: NoiseLfsr,

    /// Which register is currently latched for data writes.
    latched_register: u8,

    // Downsampling
    clock_divider: u32,
    accumulator: f32,
    channel_accumulators: [f32; 4],
    sample_count: u32,
    internal_clock_hz: u32,
    resample_phase: u32,
    hp_prev_in: f32,
    hp_prev_out: f32,
    buffer: Vec<f32>,
    channel_buffers: [Vec<f32>; 4],

    // Stereo panning (Game Gear extension). Bits 7-4 send channels 3-0 to the
    // left, bits 3-0 send them to the right. Default $FF = all to both.
    stereo_panning: u8,

    /// The stereo mix, when a machine has asked for one. It is left out of the
    /// chip's saved form, which mono machines share: see [`StereoMix`].
    #[serde(skip)]
    stereo: Option<StereoMix>,
}

/// The noise channel's two flip-flops.
///
/// They are saved in one byte, with the output in bit 0 and the clock in bit 1.
/// That byte used to hold the output alone, so a state from before the clock
/// was saved still loads, with its clock low. A version that expects only the
/// output refuses a byte with the clock high.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
struct NoiseLevels {
    output: bool,
    /// The square wave that clocks the shift register, except in TI mode 3. It
    /// toggles when `noise_counter` runs out and shifts on each rise.
    clock: bool,
}

impl From<NoiseLevels> for u8 {
    fn from(levels: NoiseLevels) -> Self {
        Self::from(levels.output) | Self::from(levels.clock) << 1
    }
}

impl TryFrom<u8> for NoiseLevels {
    type Error = &'static str;

    fn try_from(levels: u8) -> Result<Self, Self::Error> {
        if levels > 3 {
            return Err("SN76489 noise levels out of range");
        }
        Ok(Self {
            output: levels & 1 != 0,
            clock: levels & 2 != 0,
        })
    }
}

/// The left and right mixes in progress, with their filter history.
///
/// A machine that uses stereo saves this beside the chip, from
/// [`Sn76489::stereo_mix`], and puts it back with
/// [`Sn76489::restore_stereo_mix`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StereoMix {
    accumulator: [f32; 2],
    hp_prev_in: [f32; 2],
    hp_prev_out: [f32; 2],
    /// Interleaved, left first.
    buffer: Vec<f32>,
}

/// Which noise LFSR the SN76489 uses — it differs by host machine, not chip label.
///
/// The Sega-integrated PSG (315-5124 in the SMS / Game Gear / Mega Drive VDP)
/// uses a 16-bit register tapped at bits 0 and 3. Every machine with a discrete
/// TI SN76489 / SN76489A — BBC Micro, ColecoVision, SG-1000 / SC-3000, Memotech
/// MTX, Sord M5 — uses a 15-bit register tapped at bits 0 and 1. The taps change
/// the white-noise spectrum and the periodic-noise pitch.
///
/// These existing profiles also select tone-period-zero behaviour: 1,024
/// internal counts for discrete TI and one for Sega. This does not identify
/// other chip families solely by their LFSR width.
///
/// Source: <https://www.smspower.org/Development/SN76489>.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseLfsr {
    /// 16-bit register, white-noise tap bits 0+3, feedback into bit 15 — Sega
    /// SMS / Game Gear / Mega Drive (315-5124).
    Sega16,
    /// 15-bit register, white-noise tap bits 0+1, feedback into bit 14 — discrete
    /// TI SN76489 / SN76489A (BBC Micro, ColecoVision, SG-1000, MTX, Sord M5).
    Tms15,
}

impl NoiseLfsr {
    /// Tapped bits for white-noise feedback.
    const fn taps(self) -> u16 {
        match self {
            NoiseLfsr::Sega16 => 0x0009, // bits 0, 3
            NoiseLfsr::Tms15 => 0x0003,  // bits 0, 1
        }
    }

    /// Seed / reset value — the register's top bit.
    const fn seed(self) -> u16 {
        match self {
            NoiseLfsr::Sega16 => 0x8000, // bit 15
            NoiseLfsr::Tms15 => 0x4000,  // bit 14
        }
    }

    /// Bit the feedback shifts into (the register's top bit).
    const fn feedback_bit(self) -> u32 {
        match self {
            NoiseLfsr::Sega16 => 15,
            NoiseLfsr::Tms15 => 14,
        }
    }
}

impl Sn76489 {
    /// Create a new SN76489 with the given input clock and noise LFSR variant.
    ///
    /// The internal clock divides by 16, so for a 3.579545 MHz input the
    /// effective tone clock is ~223.7 kHz. The noise variant differs by host
    /// machine — see [`NoiseLfsr`].
    #[must_use]
    pub fn new(clock_hz: u32, noise_lfsr: NoiseLfsr) -> Self {
        let internal_clock = clock_hz / 16;
        Self {
            tone_period: [0; 3],
            tone_counter: [0; 3],
            tone_output: [true; 3],
            tone_attenuation: [0x0F; 3], // Muted

            noise_mode: 0,
            noise_period: 0x10,
            noise_counter: 0x10,
            noise_shift: noise_lfsr.seed(),
            noise_levels: NoiseLevels::default(),
            noise_attenuation: 0x0F,
            noise_white: false,
            noise_lfsr,

            latched_register: 0,

            clock_divider: 0,
            accumulator: 0.0,
            channel_accumulators: [0.0; 4],
            sample_count: 0,
            internal_clock_hz: internal_clock,
            resample_phase: 0,
            hp_prev_in: 0.0,
            hp_prev_out: 0.0,
            buffer: Vec::with_capacity(SAMPLE_RATE as usize / 50 + 1),
            channel_buffers: std::array::from_fn(|_| {
                Vec::with_capacity(SAMPLE_RATE as usize / 50 + 1)
            }),

            stereo_panning: 0xFF,
            stereo: None,
        }
    }

    /// Apply the panning register from now on, for [`take_buffer_stereo`].
    ///
    /// Both sides continue from the mono mix, so a chip restored from a state
    /// that has no [`StereoMix`] carries on without a click.
    ///
    /// [`take_buffer_stereo`]: Self::take_buffer_stereo
    pub fn enable_stereo(&mut self) {
        if self.stereo.is_none() {
            self.stereo = Some(StereoMix {
                accumulator: [self.accumulator; 2],
                hp_prev_in: [self.hp_prev_in; 2],
                hp_prev_out: [self.hp_prev_out; 2],
                buffer: self.buffer.iter().flat_map(|&s| [s, s]).collect(),
            });
        }
    }

    /// The stereo mix in progress, or `None` when stereo is off.
    #[must_use]
    pub const fn stereo_mix(&self) -> Option<&StereoMix> {
        self.stereo.as_ref()
    }

    /// Turn stereo on, carrying on from a saved mix.
    pub fn restore_stereo_mix(&mut self, mix: StereoMix) {
        self.stereo = Some(mix);
    }

    /// Write a byte to the PSG data port.
    ///
    /// Bit 7 = 1: latch/data byte. Bits 6-4 = register (0-7). Bits 3-0 = data.
    /// Bit 7 = 0: data byte for the previously latched register.
    pub fn write(&mut self, value: u8) {
        if value & 0x80 != 0 {
            // Latch + data
            self.latched_register = (value >> 4) & 0x07;
            let data = value & 0x0F;

            match self.latched_register {
                0 => self.tone_period[0] = (self.tone_period[0] & 0x3F0) | u16::from(data),
                1 => self.tone_attenuation[0] = data,
                2 => self.tone_period[1] = (self.tone_period[1] & 0x3F0) | u16::from(data),
                3 => self.tone_attenuation[1] = data,
                4 => self.tone_period[2] = (self.tone_period[2] & 0x3F0) | u16::from(data),
                5 => self.tone_attenuation[2] = data,
                6 => {
                    // Noise control
                    self.noise_white = data & 0x04 != 0;
                    self.noise_mode = data & 0x03;
                    self.noise_period = match self.noise_mode {
                        0 => 0x10,
                        1 => 0x20,
                        2 => 0x40,
                        3 => self.tone_period[2], // Use tone 2 period
                        _ => unreachable!(),
                    };
                    self.noise_shift = self.noise_lfsr.seed(); // Reset shift register to seed
                }
                7 => self.noise_attenuation = data,
                _ => unreachable!(),
            }
        } else {
            // Data byte for latched register
            let data = value & 0x3F;

            match self.latched_register {
                0 => self.tone_period[0] = (self.tone_period[0] & 0x00F) | (u16::from(data) << 4),
                1 => self.tone_attenuation[0] = value & 0x0F,
                2 => self.tone_period[1] = (self.tone_period[1] & 0x00F) | (u16::from(data) << 4),
                3 => self.tone_attenuation[1] = value & 0x0F,
                4 => self.tone_period[2] = (self.tone_period[2] & 0x00F) | (u16::from(data) << 4),
                5 => self.tone_attenuation[2] = value & 0x0F,
                6 => {
                    self.noise_white = value & 0x04 != 0;
                    self.noise_mode = value & 0x03;
                    self.noise_period = match self.noise_mode {
                        0 => 0x10,
                        1 => 0x20,
                        2 => 0x40,
                        3 => self.tone_period[2],
                        _ => unreachable!(),
                    };
                    self.noise_shift = self.noise_lfsr.seed();
                }
                7 => self.noise_attenuation = value & 0x0F,
                _ => unreachable!(),
            }
        }
    }

    /// Advance the noise LFSR one step and update the noise output bit.
    ///
    /// White noise feeds back the XOR (parity) of the tapped bits; periodic
    /// noise feeds back bit 0. The taps, register width, and feedback bit are
    /// the [`NoiseLfsr`] variant's — bits 0,3 into bit 15 (Sega 16-bit) or bits
    /// 0,1 into bit 14 (discrete TI 15-bit).
    fn step_noise_lfsr(&mut self) {
        let feedback = if self.noise_white {
            (self.noise_shift & self.noise_lfsr.taps()).count_ones() as u16 & 1
        } else {
            self.noise_shift & 0x01
        };
        self.noise_shift = (self.noise_shift >> 1) | (feedback << self.noise_lfsr.feedback_bit());
        self.noise_levels.output = self.noise_shift & 0x01 != 0;
    }

    /// Count one internal clock of the noise channel's own counter. Returns
    /// whether the shift register is clocked.
    ///
    /// The counter runs for half a period and the shift register moves once in
    /// each whole one. At the fixed rates half a period is 16, 32 or 64
    /// internal clocks, so shifts are 512, 1,024 or 2,048 input clocks apart,
    /// as the TI SN76489AN data sheet's Table 3 gives them. In the Sega chip's
    /// mode 3 it is the third tone channel's period N, so they are 32 x N
    /// apart (SMS Power's SN76489 notes, "Noise channel").
    fn count_noise(&mut self) -> bool {
        self.noise_counter = self.noise_counter.saturating_sub(1);
        if self.noise_counter != 0 {
            return false;
        }
        if self.noise_mode == 3 {
            // Pick up the tone channel's current period.
            self.noise_period = self.tone_period[2];
        }
        self.noise_counter = self.noise_period.max(1);
        self.noise_levels.clock = !self.noise_levels.clock;
        self.noise_levels.clock
    }

    /// Write the Game Gear stereo panning register ($06 on GG).
    ///
    /// It has no effect until [`enable_stereo`](Self::enable_stereo). Samples
    /// already generated keep the panning they were made with.
    pub fn write_stereo(&mut self, value: u8) {
        self.stereo_panning = value;
    }

    /// Tick the PSG one master clock cycle. The internal divider handles
    /// the ÷16 frequency reduction.
    pub fn tick(&mut self) {
        self.clock_divider += 1;
        if self.clock_divider < 16 {
            return;
        }
        self.clock_divider = 0;

        let previous_tone3 = self.tone_output[2];

        // Reaching zero toggles and reloads in the same counter clock:
        // for nonzero N, the tone frequency is input_clock / (32 * N).
        for ch in 0..3 {
            self.tone_counter[ch] = self.tone_counter[ch].saturating_sub(1);
            if self.tone_counter[ch] == 0 {
                // XRoar and MAME use the full ten-bit countdown for TI zero.
                // Sega's integrated PSG instead keeps the shortest interval.
                self.tone_counter[ch] = match (self.tone_period[ch], self.noise_lfsr) {
                    (0, NoiseLfsr::Tms15) => 0x400,
                    (0, NoiseLfsr::Sega16) => 1,
                    (period, _) => period,
                };
                self.tone_output[ch] = !self.tone_output[ch];
            }
        }

        let noise_clocked = match (self.noise_mode, self.noise_lfsr) {
            // Discrete TI mode 3 is clocked by the tone generator's output,
            // not an independent countdown loaded with the same numeric period.
            (3, NoiseLfsr::Tms15) => !previous_tone3 && self.tone_output[2],
            _ => self.count_noise(),
        };
        if noise_clocked {
            self.step_noise_lfsr();
        }

        // Mix and downsample
        let (sample, per_channel) = self.mix_with_channels();
        self.accumulator += sample;
        for (acc, ch) in self.channel_accumulators.iter_mut().zip(per_channel.iter()) {
            *acc += ch;
        }
        if let Some(stereo) = &mut self.stereo {
            for (channel, level) in per_channel.iter().enumerate() {
                for (side, shift) in [4, 0].into_iter().enumerate() {
                    if self.stereo_panning >> (shift + channel) & 1 != 0 {
                        stereo.accumulator[side] += level;
                    }
                }
            }
        }
        self.sample_count += 1;

        self.resample_phase = self.resample_phase.saturating_add(SAMPLE_RATE);
        if self.resample_phase >= self.internal_clock_hz {
            let avg = self.accumulator / self.sample_count as f32;

            self.buffer
                .push(block_dc(avg, &mut self.hp_prev_in, &mut self.hp_prev_out));

            let count = self.sample_count as f32;
            if let Some(stereo) = &mut self.stereo {
                for side in 0..2 {
                    let avg = std::mem::take(&mut stereo.accumulator[side]) / count;
                    stereo.buffer.push(block_dc(
                        avg,
                        &mut stereo.hp_prev_in[side],
                        &mut stereo.hp_prev_out[side],
                    ));
                }
            }
            for (i, acc) in self.channel_accumulators.iter_mut().enumerate() {
                self.channel_buffers[i].push(*acc / count);
                *acc = 0.0;
            }

            self.resample_phase -= self.internal_clock_hz;
            self.accumulator = 0.0;
            self.sample_count = 0;
        }
    }

    /// Advances `clocks` master clock cycles, exactly as that many calls to
    /// [`tick`](Self::tick) would. Only one cycle in 16 does any work.
    pub fn run(&mut self, mut clocks: u32) {
        loop {
            let idle = 15 - self.clock_divider;
            if clocks <= idle {
                self.clock_divider += clocks;
                return;
            }
            self.clock_divider = 15;
            self.tick();
            clocks -= idle + 1;
        }
    }

    /// Take the audio output buffer (drains it).
    ///
    /// Returns mono f32 samples at 48 kHz, centered around zero.
    pub fn take_buffer(&mut self) -> Vec<f32> {
        let mono = std::mem::take(&mut self.buffer);
        if let Some(stereo) = &mut self.stereo {
            stereo.buffer.clear();
        }
        self.drop_old_channel_samples(mono.len());
        mono
    }

    /// Keeps only the newest `len` samples of each channel, so a caller that
    /// never takes them doesn't collect them for ever.
    fn drop_old_channel_samples(&mut self, len: usize) {
        for channel in &mut self.channel_buffers {
            channel.drain(..channel.len().saturating_sub(len));
        }
    }

    /// Take per-channel audio buffers (drains them).
    ///
    /// Returns four mono f32 buffers at 48 kHz: tone 0, tone 1, tone 2, noise.
    /// Each channel is the raw averaged output (not DC-blocked) scaled to
    /// 0.0–0.25 range (one quarter of full mix).
    ///
    /// Taking the main buffer keeps only the channel samples for the same
    /// interval, so take these before the next one.
    pub fn take_channel_buffers(&mut self) -> [Vec<f32>; 4] {
        std::array::from_fn(|i| std::mem::take(&mut self.channel_buffers[i]))
    }

    /// Take stereo audio output (interleaved L, R pairs at 48 kHz).
    ///
    /// This and [`take_buffer`](Self::take_buffer) are two views of the same
    /// interval, so taking either empties both. Without
    /// [`enable_stereo`](Self::enable_stereo), both sides are the mono mix.
    pub fn take_buffer_stereo(&mut self) -> Vec<f32> {
        let stereo = self
            .stereo
            .as_mut()
            .map(|mix| std::mem::take(&mut mix.buffer));
        let mono = self.take_buffer();
        stereo.unwrap_or_else(|| mono.iter().flat_map(|&s| [s, s]).collect())
    }

    // -----------------------------------------------------------------------
    // Attenuation volumes
    // -----------------------------------------------------------------------

    /// Convert 4-bit attenuation to linear amplitude.
    /// 0 = full volume, 15 = silence. Each step is ~2 dB.
    fn attenuation_to_volume(att: u8) -> f32 {
        const VOLUMES: [f32; 16] = [
            1.0, 0.7943, 0.6310, 0.5012, 0.3981, 0.3162, 0.2512, 0.1995, 0.1585, 0.1259, 0.1000,
            0.0794, 0.0631, 0.0501, 0.0398, 0.0,
        ];
        VOLUMES[att as usize & 0x0F]
    }

    /// Mix all channels and return (mixed_sample, [ch0, ch1, ch2, noise]).
    /// Each value is pre-scaled by 1/4 so the sum equals the mixed output.
    fn mix_with_channels(&self) -> (f32, [f32; 4]) {
        let mut channels = [0.0f32; 4];

        for (ch, slot) in channels.iter_mut().take(3).enumerate() {
            if self.tone_output[ch] {
                *slot = Self::attenuation_to_volume(self.tone_attenuation[ch]) / 4.0;
            }
        }

        if self.noise_levels.output {
            channels[3] = Self::attenuation_to_volume(self.noise_attenuation) / 4.0;
        }

        let mixed = channels[0] + channels[1] + channels[2] + channels[3];
        (mixed, channels)
    }

    // -----------------------------------------------------------------------
    // Save/load state
    // -----------------------------------------------------------------------

    /// Serialize PSG state to a byte vector.
    ///
    /// Layout: tone_period (3×2) + tone_counter (3×2) + tone_output (3×1) +
    /// tone_attenuation (3×1) + noise_mode (1) + noise_period (2) +
    /// noise_counter (2) + noise_shift (2) + noise_output (1) +
    /// noise_attenuation (1) + noise_white (1) + latched_register (1) +
    /// stereo_panning (1) = 30 bytes.
    ///
    /// This is the register state, not everything the chip needs to carry on
    /// exactly: it leaves out the clock divider, the noise clock's level and
    /// the samples in progress. The serde form holds all of them.
    pub fn save_state(&self, out: &mut Vec<u8>) {
        for period in self.tone_period {
            out.extend_from_slice(&period.to_le_bytes());
        }
        for counter in self.tone_counter {
            out.extend_from_slice(&counter.to_le_bytes());
        }
        for output in self.tone_output {
            out.push(u8::from(output));
        }
        out.extend_from_slice(&self.tone_attenuation);
        out.push(self.noise_mode);
        out.extend_from_slice(&self.noise_period.to_le_bytes());
        out.extend_from_slice(&self.noise_counter.to_le_bytes());
        out.extend_from_slice(&self.noise_shift.to_le_bytes());
        out.push(u8::from(self.noise_levels.output));
        out.push(self.noise_attenuation);
        out.push(u8::from(self.noise_white));
        out.push(self.latched_register);
        out.push(self.stereo_panning);
    }

    /// Restore PSG state from a byte slice. Returns bytes consumed or error.
    /// The noise clock, which that state leaves out, restarts low.
    pub fn load_state(&mut self, data: &[u8]) -> Result<usize, String> {
        let needed = 30;
        if data.len() < needed {
            return Err("SN76489 state truncated".into());
        }
        let mut p = 0;
        for period in &mut self.tone_period {
            *period = u16::from_le_bytes([data[p], data[p + 1]]);
            p += 2;
        }
        for counter in &mut self.tone_counter {
            *counter = u16::from_le_bytes([data[p], data[p + 1]]);
            p += 2;
        }
        for output in &mut self.tone_output {
            *output = data[p] != 0;
            p += 1;
        }
        for attenuation in &mut self.tone_attenuation {
            *attenuation = data[p];
            p += 1;
        }
        self.noise_mode = data[p];
        p += 1;
        self.noise_period = u16::from_le_bytes([data[p], data[p + 1]]);
        p += 2;
        self.noise_counter = u16::from_le_bytes([data[p], data[p + 1]]);
        p += 2;
        self.noise_shift = u16::from_le_bytes([data[p], data[p + 1]]);
        p += 2;
        self.noise_levels = NoiseLevels {
            output: data[p] != 0,
            clock: false,
        };
        p += 1;
        self.noise_attenuation = data[p];
        p += 1;
        self.noise_white = data[p] != 0;
        p += 1;
        self.latched_register = data[p];
        p += 1;
        self.stereo_panning = data[p];
        p += 1;
        Ok(p)
    }
}

/// The raw chip output is unipolar and normally AC-coupled by the surrounding
/// hardware, so remove DC before exposing samples.
fn block_dc(input: f32, prev_in: &mut f32, prev_out: &mut f32) -> f32 {
    const DC_BLOCK_ALPHA: f32 = 0.9952;
    let output = DC_BLOCK_ALPHA * (*prev_out + input - *prev_in);
    *prev_in = input;
    *prev_out = output;
    output
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_state_rejects_every_truncated_prefix_before_mutation() {
        let mut source = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        source.write(0x8A);
        source.write(0x23);
        source.write(0xE5);
        source.write_stereo(0xA5);
        let mut encoded = Vec::new();
        source.save_state(&mut encoded);

        for length in 0..encoded.len() {
            let mut destination = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
            let mut before = Vec::new();
            destination.save_state(&mut before);
            assert_ne!(before, encoded, "fixture must detect partial mutation");

            let result = destination.load_state(&encoded[..length]);
            assert!(result.is_err(), "accepted {length}-byte truncated state");
            let mut after = Vec::new();
            destination.save_state(&mut after);
            assert_eq!(after, before, "{length}-byte input changed the chip");
        }
    }

    #[test]
    fn register_state_consumes_the_encoder_output_and_leaves_trailing_bytes() {
        let mut source = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        source.write(0x8A);
        source.write(0x23);
        source.write(0xB5);
        source.write(0xE5);
        source.write_stereo(0xA5);
        for _ in 0..128 {
            source.tick();
        }
        let mut encoded = Vec::new();
        source.save_state(&mut encoded);

        for suffix in [&[][..], &[0xDE, 0xAD, 0xBE, 0xEF][..]] {
            let mut input = encoded.clone();
            input.extend_from_slice(suffix);
            let mut destination = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
            let consumed = destination.load_state(&input).expect("complete state");
            assert_eq!(consumed, encoded.len());
            assert_eq!(&input[consumed..], suffix);
            let mut restored = Vec::new();
            destination.save_state(&mut restored);
            assert_eq!(restored, encoded);
        }
    }

    #[test]
    fn nonzero_tone_intervals_match_the_full_reference() {
        let fixture = include_str!("../tests/data/tone-intervals.csv");
        let mut rows = fixture.lines();
        assert_eq!(rows.next(), Some("channel,period,interval1,interval2"));
        let mut checked = 0;
        let mut mismatches = 0;
        let mut first_mismatch = None;
        for (index, row) in rows.enumerate() {
            let values: Vec<u32> = row.split(',').map(|v| v.parse().expect("number")).collect();
            assert_eq!(values.len(), 4);
            let [channel, period, first, second] = values[..] else {
                unreachable!("four columns checked");
            };
            assert_eq!(channel as usize, index / 1023);
            assert_eq!(period as usize, index % 1023 + 1);
            assert_eq!([first, second], [16 * period; 2], "TI frequency equation");
            for variant in [NoiseLfsr::Tms15, NoiseLfsr::Sega16] {
                let mut psg = Sn76489::new(4_000_000, variant);
                psg.write(0x80 | ((channel as u8) << 5) | (period as u8 & 15));
                for _ in 0..64 {
                    psg.tick();
                }
                psg.write((period >> 4) as u8);
                let mut previous = psg.tone_output[channel as usize];
                let mut edges = Vec::new();
                for tick in 65..100_000 {
                    psg.tick();
                    let output = psg.tone_output[channel as usize];
                    if output != previous {
                        previous = output;
                        edges.push(tick);
                        if edges.len() == 3 {
                            break;
                        }
                    }
                }
                assert_eq!(edges.len(), 3, "channel {channel}, period {period}");
                let actual = [edges[1] - edges[0], edges[2] - edges[1]];
                if actual != [first, second] {
                    mismatches += 1;
                    first_mismatch.get_or_insert((variant, channel, period, actual));
                }
                checked += 1;
            }
        }
        assert_eq!(checked, 6138);
        assert_eq!(mismatches, 0, "first mismatch: {first_mismatch:?}");
    }

    #[test]
    fn ti_zero_period_transitions_match_the_full_reference() {
        fn next_edge(psg: &mut Sn76489, channel: usize) -> u32 {
            let previous = psg.tone_output[channel];
            for tick in 1..40_000 {
                psg.tick();
                if psg.tone_output[channel] != previous {
                    return tick;
                }
            }
            panic!("missing tone edge");
        }

        let mut rows = include_str!("../tests/data/ti-zero-transitions.csv").lines();
        assert_eq!(
            rows.next(),
            Some(
                "channel,initial,phase,to_zero_first,zero_interval1,zero_interval2,from_zero_first,restored_interval1,restored_interval2"
            )
        );
        let mut checked = 0;
        let mut mismatches = Vec::new();
        for channel in 0..3 {
            for initial in [5_u32, 15] {
                for phase in 0..initial {
                    let expected: Vec<u32> = rows
                        .next()
                        .expect("reference row")
                        .split(',')
                        .map(|v| v.parse().expect("reference number"))
                        .collect();
                    assert_eq!(expected.len(), 9);
                    assert_eq!(expected[..3], [channel as u32, initial, phase]);
                    let mut psg = Sn76489::new(4_000_000, NoiseLfsr::Tms15);
                    let latch = 0x80 | ((channel as u8) << 5);
                    psg.write(latch | initial as u8);
                    next_edge(&mut psg, channel);
                    assert_eq!(next_edge(&mut psg, channel), 16 * initial);
                    for _ in 0..16 * phase {
                        psg.tick();
                    }
                    psg.write(latch);
                    assert_eq!(psg.tone_period[channel], 0, "keep the raw register");
                    let mut actual = Vec::new();
                    for _ in 0..3 {
                        actual.push(next_edge(&mut psg, channel));
                    }
                    for _ in 0..16 * phase {
                        psg.tick();
                    }
                    psg.write(latch | initial as u8);
                    for _ in 0..3 {
                        actual.push(next_edge(&mut psg, channel));
                    }
                    if actual != expected[3..] {
                        mismatches.push((channel, initial, phase, actual));
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 60);
        assert!(rows.next().is_none(), "unexpected reference rows");
        assert!(
            mismatches.is_empty(),
            "{} mismatches; first: {:?}",
            mismatches.len(),
            mismatches.first()
        );
    }

    #[test]
    fn ti_noise_follows_tone_edges_across_period_writes() {
        fn next_shift(psg: &mut Sn76489) -> [u32; 3] {
            let previous = psg.noise_shift;
            for tick in 1..65_536 {
                psg.tick();
                if psg.noise_shift != previous {
                    return [
                        tick,
                        u32::from(psg.noise_shift),
                        u32::from(psg.tone_output[2]),
                    ];
                }
            }
            panic!("missing noise shift");
        }
        let mut rows = include_str!("../tests/data/ti-noise-transitions.csv").lines();
        assert_eq!(
            rows.next(),
            Some("white,initial,phase,target,event,interval,lfsr,tone3")
        );
        let mut checked = 0;
        let mut mismatches = 0;
        let mut first_mismatch = None;
        for white in 0..2_u32 {
            for initial in [5_u32, 15] {
                for phase in 0..2 * initial {
                    for target in [0_u32, 1, 7] {
                        let mut psg = Sn76489::new(4_000_000, NoiseLfsr::Tms15);
                        psg.write(0xC0 | initial as u8);
                        for _ in 0..64 {
                            psg.tick();
                        }
                        psg.write(0);
                        for _ in 0..64 {
                            psg.tick();
                        }
                        psg.write(0xE3 | ((white as u8) << 2));
                        next_shift(&mut psg);
                        for _ in 0..16 * phase {
                            psg.tick();
                        }
                        psg.write(0xC0 | target as u8);
                        for event in 0..8 {
                            let expected: Vec<u32> = rows
                                .next()
                                .expect("reference row")
                                .split(',')
                                .map(|v| v.parse().expect("reference number"))
                                .collect();
                            assert_eq!(expected.len(), 8);
                            assert_eq!(expected[..5], [white, initial, phase, target, event]);
                            let actual = next_shift(&mut psg);
                            if actual != expected[5..] {
                                mismatches += 1;
                                first_mismatch
                                    .get_or_insert((white, initial, phase, target, event, actual));
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 1920);
        assert!(rows.next().is_none(), "unexpected reference rows");
        assert_eq!(mismatches, 0, "first mismatch: {first_mismatch:?}");
    }

    #[test]
    fn fixed_noise_rates_match_the_references_across_mode_writes() {
        fn next_shift(psg: &mut Sn76489) -> [u32; 2] {
            let previous = psg.noise_shift;
            for tick in 1..65_536 {
                psg.tick();
                if psg.noise_shift != previous {
                    return [tick, u32::from(psg.noise_shift)];
                }
            }
            panic!("missing noise shift");
        }
        let mut rows = include_str!("../tests/data/fixed-noise-transitions.csv").lines();
        assert_eq!(
            rows.next(),
            Some("from,to,phase,event,interval,ti_lfsr,sega_lfsr")
        );
        let mut expected = rows.map(|row| -> Vec<u32> {
            row.split(',')
                .map(|v| v.parse().expect("reference number"))
                .collect()
        });
        let mut checked = 0;
        for from in 0..3_u32 {
            // The TI data sheet's fixed rates, in input clocks to a shift.
            let period = 512 << from;
            for to in 0..3_u32 {
                for phase in 0..period / 16 {
                    let mut chips = [NoiseLfsr::Tms15, NoiseLfsr::Sega16]
                        .map(|variant| Sn76489::new(4_000_000, variant));
                    for psg in &mut chips {
                        psg.write(0xE0 | from as u8);
                        next_shift(psg);
                        assert_eq!(next_shift(psg)[0], period, "mode {from}");
                        ticks(psg, 16 * phase);
                        psg.write(0xE0 | (phase as u8 & 1) << 2 | to as u8);
                    }
                    for event in 0..3 {
                        let row = expected.next().expect("reference row");
                        assert_eq!(row[..4], [from, to, phase, event]);
                        let [ti, sega] = chips.each_mut().map(next_shift);
                        assert_eq!(ti, [row[4], row[5]], "TI, {row:?}");
                        assert_eq!(sega, [row[4], row[6]], "Sega, {row:?}");
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 2016);
        assert!(expected.next().is_none(), "unexpected reference rows");
    }

    #[test]
    fn sega_mode_3_noise_matches_the_reference_across_writes() {
        fn next_shift(psg: &mut Sn76489) -> [u32; 2] {
            let previous = psg.noise_shift;
            for tick in 1..200_000 {
                psg.tick();
                if psg.noise_shift != previous {
                    return [tick, u32::from(psg.noise_shift)];
                }
            }
            panic!("missing noise shift");
        }
        fn set_tone_3(psg: &mut Sn76489, period: u32) {
            psg.write(0xC0 | (period & 0x0F) as u8);
            psg.write((period >> 4) as u8);
        }
        let mut rows = include_str!("../tests/data/sega-mode3-transitions.csv").lines();
        assert_eq!(
            rows.next(),
            Some("mode,period,phase,new_mode,new_period,event,interval,lfsr")
        );
        let rows: Vec<Vec<u32>> = rows
            .map(|row| {
                row.split(',')
                    .map(|v| v.parse().expect("reference number"))
                    .collect()
            })
            .collect();
        assert_eq!(rows.len(), 2226);
        let mut mismatches = Vec::new();
        for case in rows.chunks(3) {
            let [mode, period, phase, new_mode, new_period] = case[0][..5] else {
                unreachable!("eight columns");
            };
            let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
            set_tone_3(&mut psg, period);
            psg.write(0xE0 | mode as u8);
            next_shift(&mut psg);
            next_shift(&mut psg);
            ticks(&mut psg, 16 * phase);
            if new_period != period {
                set_tone_3(&mut psg, new_period);
            }
            if new_mode != mode {
                psg.write(0xE0 | (phase as u8 & 1) << 2 | new_mode as u8);
            }
            for (event, row) in case.iter().enumerate() {
                assert_eq!(row[..5], case[0][..5]);
                assert_eq!(row[5], event as u32);
                let actual = next_shift(&mut psg);
                if actual != row[6..] {
                    mismatches.push((row, actual));
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} mismatches; first: {:?}",
            mismatches.len(),
            mismatches.first()
        );
    }

    #[test]
    fn the_noise_clock_is_saved_in_the_output_flag() {
        for levels in 0..4_u8 {
            let decoded = NoiseLevels::try_from(levels).expect("two flags");
            assert_eq!(u8::from(decoded), levels);
        }
        // What every state held before the clock was saved.
        for output in [false, true] {
            let old = NoiseLevels::try_from(u8::from(output)).expect("old flag");
            assert_eq!(
                old,
                NoiseLevels {
                    output,
                    clock: false
                }
            );
        }
        assert!(NoiseLevels::try_from(4).is_err());
    }

    #[test]
    fn untaken_channel_buffers_do_not_grow() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.write(0x90);
        for _ in 0..10 {
            for _ in 0..59_659 {
                psg.tick();
            }
            let mono = psg.take_buffer();
            assert!(psg.channel_buffers.iter().all(|ch| ch.len() == mono.len()));
        }
        assert!(!psg.take_channel_buffers()[0].is_empty());
    }

    /// Turns one channel on at full volume.
    fn sounding(psg: &mut Sn76489, channel: u8) {
        if channel < 3 {
            psg.write(0x80 | channel << 5 | 0x0E);
            psg.write(0x07);
        } else {
            psg.write(0xE4);
        }
        psg.write(0x90 | channel << 5);
    }

    fn ticks(psg: &mut Sn76489, count: u32) {
        for _ in 0..count {
            psg.tick();
        }
    }

    fn sides(stereo: &[f32]) -> [Vec<f32>; 2] {
        [0, 1].map(|side| stereo.iter().skip(side).step_by(2).copied().collect())
    }

    #[test]
    fn every_panning_value_routes_every_channel() {
        for channel in 0..4 {
            for panning in 0..=0xFF_u8 {
                let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
                psg.enable_stereo();
                sounding(&mut psg, channel);
                psg.write_stereo(panning);
                ticks(&mut psg, 20_000);
                let mut mono = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
                sounding(&mut mono, channel);
                ticks(&mut mono, 20_000);
                let mono = mono.take_buffer();
                assert!(mono.iter().any(|&sample| sample != 0.0));

                let [left, right] = sides(&psg.take_buffer_stereo());
                for (side, bit) in [(left, 4 + channel), (right, channel)] {
                    if panning >> bit & 1 != 0 {
                        assert_eq!(side, mono, "channel {channel}, ${panning:02X}, bit {bit}");
                    } else {
                        assert_eq!(side, vec![0.0; mono.len()]);
                    }
                }
            }
        }
    }

    #[test]
    fn a_panning_write_leaves_earlier_samples_alone() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.enable_stereo();
        sounding(&mut psg, 0);
        psg.write_stereo(0x10);
        ticks(&mut psg, 20_000);
        let samples = psg.stereo_mix().expect("stereo").buffer.len() / 2;
        psg.write_stereo(0x01);
        ticks(&mut psg, 20_000);
        let [left, right] = sides(&psg.take_buffer_stereo());
        assert!(right[..samples].iter().all(|&sample| sample == 0.0));
        assert!(left[..samples].iter().any(|&sample| sample != 0.0));
        assert!(right[samples..].iter().any(|&sample| sample != 0.0));
    }

    #[test]
    fn taking_either_output_empties_both() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.enable_stereo();
        ticks(&mut psg, 20_000);
        assert_eq!(psg.take_buffer_stereo().len() % 2, 0);
        assert!(psg.take_buffer().is_empty());
        ticks(&mut psg, 20_000);
        assert!(!psg.take_buffer().is_empty());
        assert!(psg.take_buffer_stereo().is_empty());
    }

    #[test]
    fn a_saved_mix_carries_on_exactly() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // What a machine gets back from the chip's own saved form.
        let mut restored = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.enable_stereo();
        for chip in [&mut psg, &mut restored] {
            sounding(chip, 0);
            sounding(chip, 1);
            chip.write_stereo(0x12);
            ticks(chip, 20_011); // part-way through a sample
        }
        restored.restore_stereo_mix(psg.stereo_mix().expect("stereo").clone());
        ticks(&mut psg, 20_000);
        ticks(&mut restored, 20_000);
        assert_eq!(restored.take_buffer_stereo(), psg.take_buffer_stereo());
    }

    #[test]
    fn stereo_turned_on_late_carries_on_from_mono() {
        let mut late = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        sounding(&mut late, 0);
        ticks(&mut late, 20_011);
        late.enable_stereo();
        ticks(&mut late, 20_000);
        let mut mono = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        sounding(&mut mono, 0);
        ticks(&mut mono, 40_011);
        let mono = mono.take_buffer();
        assert_eq!(sides(&late.take_buffer_stereo()), [mono.clone(), mono]);
    }

    #[test]
    fn new_psg_is_silent() {
        let psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // All attenuations default to $0F (silent)
        for attenuation in psg.tone_attenuation {
            assert_eq!(attenuation, 0x0F);
        }
        assert_eq!(psg.noise_attenuation, 0x0F);
    }

    #[test]
    fn latch_write_sets_tone_period_low() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Latch channel 0 tone, low nibble = $A
        psg.write(0x8A); // 1_000_1010: reg 0, data $A
        assert_eq!(psg.tone_period[0] & 0x0F, 0x0A);
    }

    #[test]
    fn data_write_sets_tone_period_high() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Latch channel 0 tone low = $5
        psg.write(0x85);
        // Data byte: high 6 bits = $3F (max)
        psg.write(0x3F);
        assert_eq!(psg.tone_period[0], 0x3F5);
    }

    #[test]
    fn attenuation_write() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Set channel 1 attenuation to 5
        psg.write(0xB5); // 1_011_0101: reg 3 (ch1 att), data 5
        assert_eq!(psg.tone_attenuation[1], 5);
    }

    #[test]
    fn noise_mode_sets_period() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Set noise: white, period mode 1 ($20)
        psg.write(0xE5); // 1_110_0101: reg 6, white + mode 1
        assert!(psg.noise_white);
        assert_eq!(psg.noise_period, 0x20);
    }

    #[test]
    fn noise_mode_3_uses_tone_2_period() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Set tone 2 period
        psg.write(0xC5); // Latch ch2 tone, low = 5
        psg.write(0x02); // High bits = 2 → period = $25
        assert_eq!(psg.tone_period[2], 0x25);

        // Set noise to mode 3
        psg.write(0xE3); // periodic, mode 3
        assert_eq!(psg.noise_period, 0x25);
    }

    #[test]
    fn tick_produces_output() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // Set channel 0: period = 1, full volume
        psg.write(0x81); // Tone 0 low = 1
        psg.write(0x00); // Tone 0 high = 0 → period = 1
        psg.write(0x90); // Ch0 attenuation = 0 (full volume)

        // Tick enough to generate samples
        for _ in 0..3_579_545 / 50 {
            psg.tick();
        }

        let buf = psg.take_buffer();
        assert!(!buf.is_empty(), "should have produced audio samples");
        assert!(
            buf.iter().any(|&s| s.abs() > 0.01),
            "should have non-zero output"
        );
    }

    #[test]
    fn silent_when_muted() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        // All channels default to $0F attenuation (silent)
        for _ in 0..3_579_545 / 50 {
            psg.tick();
        }
        let buf = psg.take_buffer();
        assert!(buf.iter().all(|&s| s == 0.0), "should be silent when muted");
    }

    #[test]
    fn attenuation_to_volume_extremes() {
        assert_eq!(Sn76489::attenuation_to_volume(0), 1.0);
        assert_eq!(Sn76489::attenuation_to_volume(15), 0.0);
    }

    #[test]
    fn downsampler_tracks_48khz_output_rate() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        for _ in 0..3_579_545 {
            psg.tick();
        }

        let buf = psg.take_buffer();
        assert!(
            (47_990..=48_010).contains(&buf.len()),
            "expected about 48 kHz of output, got {} samples",
            buf.len()
        );
    }

    #[test]
    fn output_is_dc_blocked() {
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.write(0x81);
        psg.write(0x00);
        psg.write(0x90);

        for _ in 0..(3_579_545 * 2) {
            psg.tick();
        }

        let buf = psg.take_buffer();
        let steady_state = &buf[buf.len() / 2..];
        let average = steady_state.iter().copied().sum::<f32>() / steady_state.len() as f32;
        assert!(
            average.abs() < 0.05,
            "expected DC-blocked output average near zero, got {average}"
        );
    }

    #[test]
    fn sega_zero_tone_period_matches_one_count_interval() {
        // MAME and Mesen2 model Sega zero/one periods at one internal clock
        // per toggle. This does not qualify discrete TI zero-period handling.
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.tone_period[0] = 0;
        psg.tone_counter[0] = 0;

        let mut last = psg.tone_output[0];
        let mut intervals = Vec::new();
        let mut since = 0u32;
        for _ in 0..(16 * 12) {
            psg.tick();
            since += 1;
            if psg.tone_output[0] != last {
                intervals.push(since);
                since = 0;
                last = psg.tone_output[0];
            }
        }
        // The first toggle reflects the initial counter; the steady-state
        // toggles must all be 16 input clocks apart, as for period 1.
        assert!(
            intervals.len() >= 3,
            "expected several toggles: {intervals:?}"
        );
        assert!(
            intervals[1..].iter().all(|&i| i == 16),
            "Sega period-0 tone should toggle every 16 input clocks: {intervals:?}"
        );
    }

    #[test]
    fn noise_mode3_tone2_period_zero_clamps_to_one() {
        // #211: noise slaved to tone 2 (mode 3) with a period-0 tone 2 must
        // reload the noise counter to 1, not 0.
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.tone_period[2] = 0;
        psg.noise_mode = 3;
        psg.noise_period = 0;
        psg.noise_counter = 0;
        for _ in 0..16 {
            psg.tick();
        }
        assert_eq!(
            psg.noise_counter, 1,
            "mode-3 noise with a period-0 tone 2 clamps the reload to 1"
        );
    }

    #[test]
    fn periodic_noise_period_matches_register_width() {
        // Periodic noise walks the seed bit around the ring, so its period is
        // the register width: 16 for the Sega variant, 15 for the discrete TI.
        for (variant, width) in [(NoiseLfsr::Sega16, 16u32), (NoiseLfsr::Tms15, 15u32)] {
            let mut psg = Sn76489::new(3_579_545, variant);
            psg.noise_white = false;
            psg.noise_shift = variant.seed();
            let start = psg.noise_shift;
            let mut period = 0;
            for step in 1..=64 {
                psg.step_noise_lfsr();
                if psg.noise_shift == start {
                    period = step;
                    break;
                }
            }
            assert_eq!(period, width, "periodic period for {variant:?}");
        }
    }

    #[test]
    fn white_noise_sequences_differ_by_variant() {
        let seq = |variant: NoiseLfsr| {
            let mut psg = Sn76489::new(3_579_545, variant);
            psg.noise_white = true;
            psg.noise_shift = variant.seed();
            (0..40)
                .map(|_| {
                    psg.step_noise_lfsr();
                    psg.noise_levels.output
                })
                .collect::<Vec<_>>()
        };
        assert_ne!(seq(NoiseLfsr::Sega16), seq(NoiseLfsr::Tms15));
    }

    #[test]
    fn sega16_white_noise_matches_legacy_behaviour() {
        // The 16-bit Sega variant must reproduce the previous hardcoded LFSR
        // exactly, so the Master System's noise does not regress.
        let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Sega16);
        psg.noise_white = true;
        psg.noise_shift = 0x8000;
        let mut shadow: u16 = 0x8000;
        for _ in 0..64 {
            psg.step_noise_lfsr();
            let feedback = (shadow & 0x01) ^ ((shadow >> 3) & 0x01);
            shadow = (shadow >> 1) | (feedback << 15);
            assert_eq!(psg.noise_levels.output, shadow & 0x01 != 0);
        }
    }

    /// A small xorshift generator, so a failure repeats.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 >> 16
        }

        fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit
        }

        fn byte(&mut self) -> u8 {
            self.next() as u8
        }
    }

    #[test]
    fn running_many_clocks_matches_single_clocks() {
        for seed in 1..=20_u64 {
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let lfsr = [NoiseLfsr::Sega16, NoiseLfsr::Tms15][(seed % 2) as usize];
            let mut run = Sn76489::new(4_000_000, lfsr);
            let mut stepped = Sn76489::new(4_000_000, lfsr);
            let state = |psg: &Sn76489| {
                let mut state = vec![psg.clock_divider as u8, psg.noise_levels.into()];
                psg.save_state(&mut state);
                state
            };
            for turn in 0..1_000 {
                let (value, clocks) = (random.byte(), random.below(300) as u32);
                run.write(value);
                stepped.write(value);
                for _ in 0..clocks {
                    stepped.tick();
                }
                run.run(clocks);
                assert_eq!(state(&run), state(&stepped), "seed {seed}, turn {turn}");
            }
            assert_eq!(run.take_channel_buffers(), stepped.take_channel_buffers());
            assert_eq!(run.take_buffer(), stepped.take_buffer());
        }
    }
}
