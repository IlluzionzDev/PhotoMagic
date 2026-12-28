# Phase 7 results: release

Measured 25 December 2026 on a MacBook with an M1 and 16 GB, while other programs kept it busy. Made on the branch `phase-7`. Version 0.9.0.

**The goal is met in part.** Installing, updating and uninstalling work on macOS and on clean Linux systems. **On Windows,** the tests pass, and the package is made and starts, but only on GitHub's computers. Nobody has worked with it there yet. Nobody outside has tested PhotoMagic either, so there are no reports from beta testers.

## What works

- **Packages:** a `.dmg` for macOS, a `.deb` and a `.tar.xz` for Linux, and a `.zip` for Windows. One command makes the one for your system. They are not signed, and [INSTALL.md](INSTALL.md) says how to open them anyway.
- **Releases:** pushing a tag such as `v0.9.0` makes the packages for all systems on GitHub, as a draft. No version has been released this way yet.
- **New versions** are announced if you turn that on. PhotoMagic does not replace itself.
- **Welcome and help:** new users are greeted once. F1 opens the help, which names shortcuts as you have set them.
- **Crash reports** stay on the computer. After a crash, PhotoMagic offers to show the report, and you choose whether to pass it on.
- **A second window** (F11) shows the current photo on another display, while the first one shows the grid or the tools.
- **Keyboard:** F7 lets Tab reach every control. The interface can be made larger, and faint text has more contrast.
- **Subject masks** use two models that are free to use, instead of one that was trained on pictures for non-commercial use only. See [licences](PHASE6.md#models-and-licences).

## Keeping work safe

| What went wrong, on purpose | Result |
|---|---|
| Force-quit while saving, three times | Everything that was saved is there |
| Disk full | Nothing lost. It says so, tries again, and asks before it closes |
| One change that can never be written | The others are saved |
| 36 damaged copies of photos and files that are not photos | No crash. Those that cannot be opened say why |
| A crash while working on a photo | Reported like any other error, and the app goes on |

Not tried: unplugging a drive while photos on it are being edited.

## Measured

| | Result |
|---|---|
| Packages for macOS and Linux | about 24 MB each, 87 MB once installed on a Mac |
| Processor use when nobody does anything | none |
| Slider to finished picture, typical / slowest 5% | 6 / 8 ms, with other work going on |
| Finding the subject, 24 MP | 2.7 s, before 1.9 s |

- **A mistake found on the way:** without any photos, PhotoMagic kept one processor core busy all the time. So did the Export window. A test now makes sure that every screen, window and tool comes to rest.
- **Subject masks compared** with the former model on 48 photos: nearly the same for most people, vehicles and birds. Now and then a person in a group is missed or only partly covered. In landscapes, where nothing stands out, both guess, and differently.

## Where it was tried

| System | How |
|---|---|
| macOS 15 on an M1 | All tests, the self-test on two folders of photos, and the package |
| Ubuntu 24.04 and Fedora 42, ARM | In containers, without a graphics chip: tests, parts of the self-test, and installing, updating and removing |
| Windows, on GitHub's computers | Without a graphics card (28 December): all tests, making the package, and starting it. The library, Develop and the help look as they should. The self-test stops early there, as the computer is too slow for it and the window smaller |
| Ubuntu 24.04 and 26.04 on Intel and AMD, on GitHub's computers | Without a graphics card (28 December): all tests, and making the packages |

## Known gaps

- **Windows without a graphics card,** as in many virtual machines, crashes as soon as something is healed. The fault is in the software that comes with Windows for drawing there. The tests use a newer version of it, which does not have the fault.
- **Screen readers** cannot read the interface, although controls have names.
- **The point curve** cannot be edited with the keyboard. Its four region sliders can.
- **Macs with Intel chips** are not supported, as the AI tools' engine has no ready-made version for them.
- **Unsigned packages** make macOS and Windows warn the first time.
- **Photos that already have a subject mask** get a new one, which can differ a little. They need the models for people and objects. The former model is deleted at the next start, which frees 179 MB.

## Before the first public release

1. Try the package on a real Windows computer and a Linux computer with a graphics chip.
2. Let a few people use it for a while.

## Trying it

```sh
cargo run --release -p pm-pack                # makes the package in target/packages
PHOTOMAGIC_TEST=windows target/release/photomagic --self-test <folder for screenshots> <folder of photos>
```

`rest` instead of `windows` checks that everything comes to rest, and `damaged` opens a folder of broken files.
