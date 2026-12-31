# ti-sn76489

The Texas Instruments SN76489 programmable sound generator, as a Rust crate
you can use on its own.

| Crate | Registry |
|---|---|
| [`emu198x-ti-sn76489`](https://github.com/emu198x/ti-sn76489/tree/main/crates/emu198x-ti-sn76489) | [crates.io](https://crates.io/crates/emu198x-ti-sn76489) |

Part of [Emu198x](https://emu198x.github.io/), a family of cycle-accurate
retro-computing emulators. The BBC Micro, ColecoVision, Memotech MTX, Sega
Master System, SG-1000, Mega Drive, Sord M5 and Game Gear use it.

## What it models

The crate models the sound generator as the machine's CPU sees it:

- **Tone:** three square-wave channels, each with a 10-bit period and 4-bit
  attenuation.
- **Noise:** one channel with a 3-bit mode register that selects a fixed rate
  or the third tone channel, and white or periodic feedback.
- **Output:** the mix downsampled to 48 kHz, with DC removed, plus per-channel
  buffers.
- **State:** the whole chip through serde, including the noise clock's level,
  and the register state on its own through `save_state`.

The input clock is divided by 16 inside the chip. The caller steps the crate
on the input clock; it owns no bus and makes no callbacks.

It covers the pin-compatible parts under one model: the SN76489, SN76489A,
SN76494, NCR8496 and the Sega PSG 315-5124. A `NoiseLfsr` value selects the
behaviour that differs. `Tms15` is the discrete TI chip: a 15-bit noise
register tapped at bits 0 and 1, and a zero tone period that reloads 1,024
internal counts. `Sega16` is the Sega-integrated chip: a 16-bit register
tapped at bits 0 and 3, and a zero period that keeps the shortest interval.
The source does not separate the other revisions, and I have not checked
whether they behave differently.

## Using it

```rust
use emu198x_ti_sn76489::{NoiseLfsr, Sn76489};

let mut psg = Sn76489::new(3_579_545, NoiseLfsr::Tms15);
psg.write(0x8A); // latch tone 0, low four bits of the period
psg.write(0x0F); // high six bits of the period
for _ in 0..16 {
    psg.tick(); // one input clock
}
let samples = psg.take_buffer(); // mono f32 at 48 kHz
```

The [API documentation](https://docs.rs/emu198x-ti-sn76489) is on docs.rs.

## How it is checked

Each row is a test in
[`src/lib.rs`](https://github.com/emu198x/ti-sn76489/blob/main/crates/emu198x-ti-sn76489/src/lib.rs),
using the fixtures described in the
[test-data notes](https://github.com/emu198x/ti-sn76489/blob/main/crates/emu198x-ti-sn76489/tests/data/README.md).
XRoar and MAME are implementations, not measurements of hardware.

| Area | Checked against |
|---|---|
| Nonzero tone periods, all three channels, both variants | XRoar at commit `b8491ab9`, run unchanged. The TI SN76489AN datasheet, PDF page 2, independently gives 16 times the period between output toggles |
| Discrete-TI zero period, three channels, periods 5 and 15, every counter phase | XRoar at the same commit. MAME independently maps discrete-TI zero to 1,024 |
| Sega zero period | MAME and Mesen2, per a test comment |
| The three fixed noise rates on both variants, and changing rate at every internal clock of a shift | The TI SN76489AN data sheet, Table 3: input clock / 512, / 1,024 and / 2,048. XRoar at the same commit and ares at commit `0ac4d822`, both run unchanged, give the same intervals and shift-register contents |
| Sega mode-3 noise, at periods from 0 to 1,023, with the third tone's period or the noise rate changed at every internal clock of a shift | SMS Power's SN76489 notes: the counter is reset to the third tone's period, and the shift register moves once for every two times it runs out. ares at commit `0ac4d822`, run unchanged, gives the same intervals and shift-register contents. MAME and Genesis Plus GX also shift every 32 times the period |
| Discrete-TI mode-3 noise following the tone edges | XRoar at the same commit. The datasheet, page 3, names tone generator 3 output as the selected clock |
| Game Gear panning: all 256 values on all four channels, a change part-way through, and carrying on from a saved mix part-way through a sample | The register layout in SMS Power's SN76489 notes. MAME and Mesen2 use the same one |
| Register writes, attenuation, noise mode periods, DC removal, saved-state loading | Unit tests that name no outside source |

No test here compares the crate with a recording from a real chip.

## Known accuracy bugs

Every Emu198x chip shares one issue tracker, in the
[emulator's repository](https://github.com/emu198x/emu198x/issues?q=is%3Aissue%20is%3Aopen%20label%3Achip%3Ati-sn76489),
where this chip's issues carry the `chip:ti-sn76489` label. This list was last
checked against it on 31 December 2026.

I know of none. The uncertainties below may turn out to hide some.

## Uncertainties

These are places where I don't know that the crate is right.

- **Zero tone period.** The datasheet does not specify it. The discrete-TI
  value follows XRoar and MAME, and the test data notes call these
  implementation comparisons, not measurements of hardware.
  ([emu198x#211](https://github.com/emu198x/emu198x/issues/211))
- **Power-on phase and write timing.** The test data does not qualify the
  power-on phase, or the timing of a write within a clock. No measurement
  settles them.
  ([emu198x#211](https://github.com/emu198x/emu198x/issues/211))
- **Which noise bit is the output.** ares presents the bit shifted out;
  Mesen2 and this crate present bit 0 after the shift. The issue records 234
  output-bit disagreements as unresolved.
  ([emu198x#211](https://github.com/emu198x/emu198x/issues/211))
- **Whether noise stays clocked in mode 3.** XRoar holds the independent TI
  noise clock in that mode; openMSX assumes it runs on. The crate slaves
  noise to the tone edge on the discrete TI model, with the rising-edge
  convention taken from XRoar.
  ([emu198x#211](https://github.com/emu198x/emu198x/issues/211))
- **When a panning write takes effect.** The crate applies it at the chip's
  next internal clock, which is up to 16 input clocks later. I have no
  measurement of the real delay.

## Reporting a difference from real hardware

Open an issue on
[emu198x/emu198x](https://github.com/emu198x/emu198x/issues/new/choose),
whether you use this crate on its own or inside the emulator. This
repository takes pull requests but not issues, so that every report is in
one place and nobody has to know which chip is at fault before filing.

The most useful reports name the machine and the chip's part number, include
the register sequence, and say what real hardware does and how you know: a
datasheet page, a recording, or a test.

## Contributing

See the [contributing guide](https://github.com/emu198x/.github/blob/main/CONTRIBUTING.md).
A fix should cite the hardware source it follows and come with a test that
fails without it.

## Releases and licence

The crate is versioned on its own and bumps only when it changes; see the
[changelog](https://github.com/emu198x/ti-sn76489/blob/main/crates/emu198x-ti-sn76489/CHANGELOG.md).
Releases go through release-plz: merging its release pull request tags the
crate and publishes it.

Licensed GPL-2.0-or-later.
