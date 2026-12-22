Describe the problem and the behavior after this change.

## Validation

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` and `scripts/check-clean.sh` pass.
- [ ] `scripts/test-gui.sh` passes when windows change, `scripts/test-install.sh` when the installer changes.
- [ ] GUI changes checked with `gui --demo`, including reduced motion and keyboard access.
- [ ] Documentation and `CHANGELOG.md` updated for user-visible changes.

State any remaining limitations. For hardware changes, distinguish simulated checks from physical-device observations and describe settings changed.
