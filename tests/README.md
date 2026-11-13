# Test layout

Rust test implementations live outside `src/`:

- `unit/` mirrors the production source tree and contains unit tests and their
  private helpers. Production modules contain only conditional module links to
  these files, preserving private access without widening the public API.
- `steam_identity.rs` is a Cargo integration test using the public library.
- `smoke/` contains the network and managed interoperability executables.
  Explicit Cargo binary targets preserve their existing invocation commands.
- `fixtures/` contains native test shims and filesystem fixture helpers.
- PowerShell scripts exercise packaging, installation and local service setup.

Run Rust tests and lint from the repository root:

```powershell
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
```

Run the complete prototype workflow, including the Rust server and native packaging:

```powershell
pwsh -NoProfile -File tools/verify-prototype.ps1 -Offline -Native
```

The smoke programs need their documented local server fixtures; the verification
script starts the managed fixture automatically. Native game checks remain in
`native_menu_smoke.md`.

Rust distinguishes private unit tests from public integration tests. This project
keeps both physically in `tests/`, using external module paths for unit tests.
See the [Rust Book's test organization](https://doc.rust-lang.org/book/ch11-03-test-organization.html)
and the [Rust Reference's module path attribute](https://doc.rust-lang.org/reference/items/modules.html#the-path-attribute).
