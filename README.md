<p align="center">
  <img src="logo.png" alt="evil-winrm-rs" width="360">
</p>

# evil-winrm-rs

This administration-only branch provides authenticated WinRM and PowerShell sessions, resumable and compressed file transfers, and an interactive terminal on Linux and Windows. It omits automated remote-control servers, remote SOCKS forwarding, pass-the-hash and raw ticket import, managed payload loaders, and security bypass helpers.

## Quick start

```sh
# The password prompt is hidden.
evil-winrm-rs -i windows.example.test -u 'DOMAIN\user'

# HTTPS with server certificate verification
evil-winrm-rs -i windows.example.test -u 'DOMAIN\user' --ssl --verify-tls

evil-winrm-rs --help
```

Connection errors show the attempted scheme, host, and port, and identify TCP, TLS, or authentication failures when the cause is known.

With `--json`, classified connection failures also include `error_code`: `dns_resolution`, `tcp_connect`, `tls_handshake`, `authentication`, `timeout`, `connection`, or `http_request`. Successful commands and other failures omit this field; `error` still contains the human-readable message.

Inside the shell, run `menu` for helpers. Tab completes commands and paths; Ctrl+C stops the current command or transfer.

### Interactive Windows executables

At the remote prompt, prefix a direct `.exe` path with `interactive`:

```text
interactive .\tool.exe
```

The executable runs in a Windows pseudoconsole in the current PowerShell runspace. Other commands, including `.exe` paths without the prefix, use normal PowerShell execution.

Use `interactive` when a program needs console input. Input is line-based, and console behavior can differ from a local terminal. It accepts an explicit remote `.exe` path and arguments, not PowerShell pipelines.

## Install

Linux release archives are built natively for x86-64 and ARM64; Windows archives are x64. The ARM64 release is built and smoke-tested on Debian Bookworm (glibc 2.36+). The Linux x86-64 release requires glibc 2.39+. Both Linux releases need OpenSSL 3 and Kerberos/GSSAPI runtime libraries. Windows packages use static OpenSSL.

### Build on Linux ARM64

On a 64-bit ARM Linux host (`uname -m` reports `aarch64`), install Rust 1.98 or newer and the .NET 8 SDK. On Ubuntu, install `build-essential`, `pkg-config`, `libclang-dev`, `libkrb5-dev`, and `libssl-dev`. Then run:

```sh
cargo build --release --locked --all-features --target aarch64-unknown-linux-gnu
target/aarch64-unknown-linux-gnu/release/evil-winrm-rs --version
```

The target is the local client's architecture. Remote console programs still run on the Windows host and must be compatible with that host.

## Credits and license

Based on [Evil-WinRM](https://github.com/Hackplayers/evil-winrm) and [evil-winrm-py](https://github.com/adityatelange/evil-winrm-py).

[LGPL-3.0-or-later](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.md) for dependencies and helper attributions.
