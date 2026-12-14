# SigmaOS-hexdump
SigmaOS component. License: GPL-3.0-or-later. Rolling release.
## Build
```sh
cargo build && cargo test
```
## Usage
```sh
hexdump [options] <file>...
hexdump -C file        # canonical hex+ASCII
hexdump -e '"%07.7_ax " 8/2 "%04x " "\n"' file
```
## See Also
- [SigmaOS](https://github.com/AaryanSinghChauhan09/SigmaOS)
