<div align="center">

# 🎤 KTV

**Turn your PC into a karaoke room.**

Play a song in any app. Grab a mic. Sound fantastic.

[![CI](https://github.com/zhengnanli/ktv/actions/workflows/ci.yml/badge.svg)](https://github.com/zhengnanli/ktv/actions/workflows/ci.yml)

<picture>
<source media="(prefers-color-scheme: light)" srcset="docs/window-light.png">
<img src="docs/window.png" alt="The KTV window, with two mics on and the Auto-Tune sound picked" width="900">
</picture>

</div>

You know that karaoke-room sound, where the echo makes everyone a little bit
better than they are? That's KTV. Put a song on in YouTube, Spotify or anything
else, and KTV adds your voice on top with live echo, reverb and auto-tune.

## Why you'll like it

- 🎶 **Your music, your app.** No song library and no subscription. If your PC
  can play it, you can sing over it.
- 🤖 **Auto-tune.** A gentle nudge into key, or the full robot.
- 👯 **Made for duets.** Two mics, each with its own volume and its own tuning.
- 🔇 **Fights the screech.** Singing through speakers? The feedback guard listens
  for howling and cuts it.
- ⚡ **Quick.** About 17 ms of buffering, so your voice keeps up with you.
- ✨ **See your voice.** A live spectrum sparkles behind the equalizer, so you can
  shape your sound by eye while you sing.
- 💾 **Keep what works.** Save your sound to a file and load it another night, or on
  another PC.
- 🌗 **Dark or light.** Pick the theme that suits the room.
- 🔍 **Any size.** Stretch the window and everything grows with it, so you can read
  it from across the room.
- 📦 **One file.** Nothing to install, and no account. Your voice is never
  recorded and never leaves your PC.

## Pick a sound

| Sound | What you get |
| --- | --- |
| **KTV Classic** | The karaoke room: bouncy echo, warm reverb |
| **Ballad** | Long echoes and a deep, slow reverb for the big notes |
| **Pop** | Bright, close and polished |
| **Rock** | Loud, steady and up front, with a quick slap of echo |
| **Concert Hall** | Nearly four seconds of reverb. Bow afterwards. |
| **Auto-Tune** | Full robot |
| **Host / Speech** | Clear and dry, for talking between songs |
| **Natural** | Just you, in a nicer room |

Every sound is a starting point. Drag any knob to make it yours, then press
**Save** to keep it in a file. **Load** brings back every knob, the equalizer, the
song key and the feedback guard's settings. Your devices, your mic switches, the
speakers or headphones choice and the theme stay as they are.

## Shape it yourself

Press **Advanced** for a big equalizer with eight bands.

<picture>
<source media="(prefers-color-scheme: light)" srcset="docs/advanced-light.png">
<img src="docs/advanced.png" alt="The advanced mode, with a live voice spectrum and sparkles behind eight equalizer bands" width="900">
</picture>

- **Drag a number** up for more, down for less, or sideways to another pitch.
  Hold Shift for fine steps, and double-click to flatten it.
- **Scroll on it** to make it narrower or wider. The knobs below set the same
  things exactly.
- **Something sounds harsh?** Sing the note, point at the peak to read its pitch,
  and pull a narrow band down on it.
- **Voice sounds muddy?** Try a gentle dip somewhere between 200 and 500 Hz.

The purple shape is your voice after the equalizer, so you see each change as you
make it.

## Start singing

1. **[Download it](https://github.com/zhengnanli/ktv/releases/latest).** On Windows,
   take the `x64` file for an Intel or AMD PC, or `arm64` for a Windows on ARM PC.
   On Linux, take the `linux-x64` file and unpack it. On a Mac,
   [build it](#build-it).
2. **Turn your speakers down.** Really.
3. Open the file and press **Start**.
4. Play a song, pick a sound, and bring the volume up slowly.

The program isn't signed, so Windows may warn you the first time you open it.

### Get the best out of it

- **Hearing yourself twice?** Turn off **direct monitoring** on your audio
  interface.
- **Speakers or Headphones?** Pick the one you're using. Speakers turns on the
  feedback guard. Headphones leaves your pitch untouched.
- **Auto-tune picking wrong notes?** Set the **Song key**. With **Any note**, it
  moves you to the nearest semitone, which may not be in the song.
- **Want just a little help?** Turn up **Strength** on any sound. Low settings
  keep your vibrato.
- **Two singers?** Mic 1 and Mic 2 are the first two inputs of your interface. If
  Linux lists them as two microphones, set the interface to the **Pro Audio** profile
  in your sound settings, so that they become one.
- **Knobs:** drag up or down, hold Shift for fine steps, double-click to reset.

## Under the hood

It's all Rust, with the effects written from scratch.

```mermaid
flowchart LR
    M1([Mic 1]) --> S1["Low cut · howl notches · gate<br>auto-tune · compressor · EQ"]
    M2([Mic 2]) --> S2["The same again"]
    S1 --> F["Feedback shift"]
    S2 --> F
    F --> Dry --> L[Limiter]
    F --> Echo --> L
    F --> Reverb --> L
    L --> O([Speakers])
```

| | Measured | How |
| --- | --- | --- |
| Buffering, Windows | 17 ms | One USB interface at 48 kHz. The converters add a little more. |
| Buffering, Linux | 13 to 16 ms | One USB display at 48 kHz. The USB driver held about 14 ms more. |
| Buffering, macOS | 22 ms | A MacBook Pro's own mic and speakers at 48 kHz, with the sound muted. The converters add a little more. |
| Processor time | About 3% of what's available | Two mics with every effect on, on one desktop PC |
| Tuning | Within 0.1 cents of the note | Steady computer-made vowels |
| Feedback guard | 6 to 8 dB more volume before howling | Three simulated rooms |

### Build it

You need Rust 1.95 or newer and, on Windows, the Visual Studio C++ Build Tools.
On Linux, install these first:

```
sudo apt install gcc libpipewire-0.3-dev libclang-dev libfontconfig1-dev pkg-config   # Ubuntu, Debian
sudo pacman -S --needed base-devel pipewire clang fontconfig                          # Arch
```

On a Mac, install Xcode or its command line tools.

Then, on any system:

```
cargo build --release
cargo test --workspace
```

The programs land in `target/release`. Each is a single file, for 64-bit
Windows 10 or 11, or for a Linux desktop that plays its sound through PipeWire.

On a Mac, run `scripts/bundle-macos.sh` instead and open `dist/KTV.app`. macOS asks for
the microphone the first time you press **Start**. Allow it, then press **Start** again.

<details>
<summary>Windows on ARM, and other build notes</summary>

To build the ARM version on an Intel or AMD PC, add "MSVC ARM64 build tools" in
the Visual Studio Installer, then:

```
rustup target add aarch64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc
```

If Windows reports `LNK1104`, the project folder's path is too long. Move the
project, or set `CARGO_TARGET_DIR` to a short folder.

</details>

### Find your way around

| Folder | What it holds |
| --- | --- |
| `crates/ktv-dsp` | The effects. No operating system code. |
| `crates/ktv-audio` | Live audio: `wasapi.rs` for Windows, `coreaudio.rs` for macOS and `pipewire.rs` for Linux. |
| `crates/ktv-app` | The control window. |
| `crates/ktv-cli` | A command-line tool: `devices`, `presets`, `render`, `live` and `bench`. |

Every code push is tested on GitHub's Windows (Intel/AMD and ARM) and Linux
machines.

## Good to know

- **It can't change the song's key.** The music never passes through KTV.
- **Use one interface for the mic and the speakers.** With two separate devices,
  KTV corrects for their clocks drifting apart, but that has only been simulated.
- **ARM is new.** Its tests pass on a real ARM machine, but nobody has sung through
  it on an ARM PC yet.
- **macOS is new.** One person has sung through it, on a MacBook Pro with a wired USB
  headset. Bluetooth mics may not open, and they add too much delay anyway. If you plug in
  headphones while you sing, press **Start** again.
- **Linux is new.** It has run on real mics and speakers with the sound muted, but
  nobody has sung through it on Linux yet. The download needs Ubuntu 24.04, Debian 13,
  Fedora 40 or anything newer. On an older system with PipeWire 0.3.50 or later,
  [build it](#build-it).
- **Linux needs two services** that most desktops already have: PipeWire for the
  sound, and `xdg-desktop-portal` for the **Save** and **Load** dialogs.
- **Crackles on Linux?** Start it with `PIPEWIRE_LATENCY=512/48000 ktv`. A larger
  number is steadier, and a smaller one is quicker.

## License

[MIT](LICENSE). Use it, change it and share it, as long as you keep the notice.
