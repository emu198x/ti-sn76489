# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.4](https://github.com/emu198x/ti-sn76489/compare/emu198x-ti-sn76489-v0.1.3...emu198x-ti-sn76489-v0.1.4) - 2026-12-31

### Fixed

- stop tone-driven noise playing almost an octave high on Sega machines
- play the fixed noise rates at the right speed

## [0.1.3](https://github.com/emu198x/ti-sn76489/compare/emu198x-ti-sn76489-v0.1.2...emu198x-ti-sn76489-v0.1.3) - 2026-12-29

### Performance

- run the SN76489 through many clocks at once

## [0.1.2](https://github.com/emu198x/ti-sn76489/compare/emu198x-ti-sn76489-v0.1.1...emu198x-ti-sn76489-v0.1.2) - 2026-12-23

### Added

- apply the Game Gear's stereo panning

### Fixed

- stop collecting channel samples that nobody takes

## [0.1.1] - 2026-12-02

### Changed

- Released from its own repository, [emu198x/ti-sn76489](https://github.com/emu198x/ti-sn76489), with its history. Since 0.1.0 only tests and internal refactors changed; behaviour is the same.

## 0.1.0

### Added

- First release under the `emu198x-ti-sn76489` name. Until now the crate was
  `ti-sn76489`, versioned with the Emu198x suite and unpublished; the entries below are from that name.

## [0.2.0](https://github.com/emu198x/emu198x/releases/tag/ti-sn76489-v0.2.0) - 2026-06-04

### Added

- *(ti-sn76489)* port donor SN76489AN PSG chip crate

### Other

- *(release)* independent per-machine versioning, baseline 0.2.0
- rustfmt the workspace clean
- clear remaining workspace clippy issues
