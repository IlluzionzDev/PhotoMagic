# Install, update and uninstall

PhotoMagic is free and open source, and its packages are **not signed**: that needs a paid account with Apple and Microsoft. macOS and Windows therefore warn you the first time. If you would rather not trust a package, [build it yourself](#build-it-yourself), which is one command and gives no warning.

Your library, edits and presets are kept apart from the app. They stay when you update or uninstall. Your photos are never moved or changed.

| System | Needs |
|---|---|
| macOS | 13.4 or newer, and a Mac with an Apple chip (M1 or later) |
| Windows | 10 or 11, 64-bit, and graphics with DirectX 12 or Vulkan |
| Linux | Ubuntu 24.04, Debian 13, Fedora 40 or newer, and graphics with Vulkan |

## macOS

1. Open the `.dmg` file and drag PhotoMagic onto Applications.
2. Open it. macOS says that it cannot check the app. Choose **Done**.
3. Open System Settings > Privacy & Security, scroll down and choose **Open Anyway**. This is only needed once for each version.

**Update:** the same steps, and choose Replace. macOS may ask again whether PhotoMagic may look into your folders, as it cannot tell that the new version is from the same people.

**Uninstall:** move PhotoMagic from Applications to the bin.

## Windows

1. Unpack the `.zip` file, and move the folder to where you keep your programs.
2. Start `PhotoMagic.exe`. If Windows says that it protected your PC, choose **More info** and **Run anyway**.

**Update:** close PhotoMagic and replace the folder with the new one.

**Uninstall:** delete the folder.

## Linux

On Debian and Ubuntu:

```sh
sudo apt install ./photomagic_*.deb     # install or update
sudo apt remove photomagic              # uninstall
```

On any other system, unpack the `.tar.xz` file, and run this in its folder:

```sh
./install.sh             # install or update, for you alone and without a password
./install.sh --remove    # uninstall
```

It says so if a library is missing.

## New versions

Turn on "Look for a new version once a week" under F1, or choose Help > Look for a New Version at any time. PhotoMagic only tells you about a new version and opens its page. It never replaces itself.

## Where your work is kept

| System | Library, edits, presets and AI models | Previews, which can be made again |
|---|---|---|
| macOS | `~/Library/Application Support/PhotoMagic` | `~/Library/Caches/PhotoMagic` |
| Windows | `%APPDATA%\PhotoMagic` | `%LOCALAPPDATA%\PhotoMagic` |
| Linux | `~/.local/share/PhotoMagic` | `~/.cache/PhotoMagic` |

To move to another computer, close PhotoMagic and copy the first of the two folders. If you delete it, your edits, ratings and collections are gone, so only do that if you want nothing to remain.

## Build it yourself

You need [Rust](https://rustup.rs) 1.95 or newer and a C compiler: Xcode's command line tools on macOS, the C++ build tools of Visual Studio on Windows, or on Ubuntu the packages in [`packaging/linux/Dockerfile`](../packaging/linux/Dockerfile).

```sh
cargo run --release -p pm-pack
```

This builds the app and puts the package for your system in `target/packages`. It takes about 5 GB of memory. If the build is stopped for lack of it, set `CARGO_BUILD_JOBS=1`. To try PhotoMagic without a package, use `cargo run --release -p pm-app`.

If you publish a version of your own, set `repository` in `Cargo.toml` to its address first. That is where the app looks for new versions, and where it sends people who want to report a problem.
