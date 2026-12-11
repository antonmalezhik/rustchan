# Rustchan

A desktop app for browsing 4chan threads. Images, GIFs and videos from a thread in one window, as a gallery.

![Rustchan](screenshots/img1.jpg)

## Features

- **Boards and catalog.** Switch between boards, sort threads and browse a grid of thread previews.
- **Viewer.** Images, GIFs and videos one after another. Zoom with the mouse wheel or by double-clicking.
- **Slideshow.** Photos advance on a timer, videos move on when they end.
- **Filters.** Hide threads by words in the title.
- **Thread position.** A thread opens where you left off. Threads can be pinned.
- **Files.** Save to disk or copy to the clipboard.

## Download

Get the latest `rustchan-windows64.exe` from the [Releases](https://github.com/antonmalezhik/rustchan/releases) page and run it. No installer is needed.

## Requirements

- Windows
- ffmpeg, only for video and WebM playback. Install it with one command in the command prompt and restart the program:

```
winget install ffmpeg
```

Without ffmpeg, images open as usual.

## Build from source

You need the [Rust toolchain](https://www.rust-lang.org/tools/install).

```
git clone https://github.com/antonmalezhik/rustchan.git
cd rustchan
cargo build --release
```

The executable will be in `target/release`.

## Screenshots

<p>
<img src="screenshots/img2.jpg" width="49%">
<img src="screenshots/img3.jpg" width="49%">
</p>

## License

The project is free and open source. You can use, modify and distribute it freely, and no attribution is required.

The code was written with Claude AI.
