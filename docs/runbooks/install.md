# Install Vocs 3D Studio

Studio is one program. It doesn't need Python, Node or a browser.

## Get it

On GitHub, open **Actions > Package Studio**, press **Run workflow**, and wait until it's done. That takes about half an hour. The setup program for Windows and the disk image for a Mac are then under **Artifacts**, for five days.

To make it yourself, install [rustup](https://rustup.rs) and a C++ compiler, and on Windows also [Inno Setup 6](https://jrsoftware.org/isinfo.php). Then run `cargo run --locked -p studio-packaging` in `rust/`. The result is in `rust/dist`.

Both contain `Notices.txt`, which says whose software is in Studio and under which conditions. Keep it with every copy.

## Windows 10 or 11

1. Open `Vocs-3D-Studio-<version>-setup.exe`. Windows may say that it protected your computer, because nobody at Microsoft knows the program. Choose **More info**, then **Run anyway**.
2. It installs for you alone, without rights over the whole computer. You can pick another folder, also on another drive.
3. Studio is in the Start menu.

To slice, you also need [Bambu Studio 2.9.1](https://github.com/bambulab/BambuStudio/releases). If it isn't in its usual place, choose its folder under **Settings**.

## Mac with an Apple processor, macOS 13 or later

1. Open `Vocs-3D-Studio-<version>.dmg` and drag Studio to **Applications**.
2. The first time, macOS says that it can't check the app, because it isn't registered with Apple. Close that message, open **System Settings > Privacy & Security**, and choose **Open Anyway** next to Studio's name. After that it opens like any other app.
3. If you add a printer, macOS asks whether Studio may look for devices in your network. Without that it can't reach the printer.
4. Keys are in the keychain. After an update, macOS asks once whether Studio may still use them.

Slicing doesn't work on a Mac yet.

## The first time

Studio asks where your library should be. It has your models, every version of them, and your print files, so pick a drive with room. You can move it later under **Settings**.

## Open files with Studio

Double-click a Studio project or a backup. For a model, right-click it and choose **Open with**: Studio is in that list, and other programs stay the usual ones for models unless you change that. If Studio is running, the file opens there.

Under **Settings > New models**, Studio can watch a folder, such as the one for downloads, and import what appears there.

You can also drop files on the window. In the library, each one becomes a project. On a project, they go on the plate you're looking at.

## Messages

When you're in another program, Studio tells you that a plate is sliced, that a print ended or waits for you, or that a model from Meshy is there. A Mac asks once whether Studio may do that. You can turn it off under **Settings > Messages**.

## Update

Install the new version over the old one. Your library stays, and Studio updates it when it opens. An older version can't open it after that, so make a backup under **Settings** first.

## Remove

On Windows, remove Studio under **Settings > Apps**. On a Mac, drag it to the bin. Neither deletes your library. Where that is, is under **Settings** in Studio; delete the folder yourself if you don't want it any more.
