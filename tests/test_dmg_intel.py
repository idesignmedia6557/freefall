"""Intel Mac DMG (experimental): scripts/dmg_brain.py picks the runtime for the
architecture, builds cryptography from source only on Intel, and refuses to
start that build without Rust and OpenSSL 3. Runs on any OS; no Mac needed."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture
def dmg():
    sys.path.insert(0, str(ROOT / "scripts"))
    try:
        import dmg_brain

        yield dmg_brain
    finally:
        sys.path.remove(str(ROOT / "scripts"))


def test_both_runtimes_are_pinned_alike(dmg):
    arm, intel = dmg.RUNTIMES["arm64"], dmg.RUNTIMES["x86_64"]
    assert set(arm) == set(intel)
    for key in ("python", "release"):
        assert arm[key] == intel[key], key
    assert "aarch64-apple-darwin" in arm["asset"] and "x86_64-apple-darwin" in intel["asset"]
    assert arm["sha256"] != intel["sha256"]
    for rt in (arm, intel):
        assert len(rt["sha256"]) == 64 and int(rt["sha256"], 16) >= 0


def test_arch_comes_from_the_build_script(dmg):
    assert dmg.mac_arch({"FREEFALL_DMG_ARCH": "x86_64"}) == "x86_64"
    assert dmg.mac_arch({"FREEFALL_DMG_ARCH": "arm64"}) == "arm64"
    with pytest.raises(SystemExit, match="no pinned runtime"):
        dmg.mac_arch({"FREEFALL_DMG_ARCH": "ppc"})


def test_off_a_mac_the_default_stays_apple_silicon(dmg, monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")
    assert dmg.mac_arch({}) == "arm64"


def test_one_lock_holds_the_cryptography_sdist(dmg):
    # Intel installs cryptography from its sdist, so the shared lock must hash it.
    lock = dmg.parse_lock(dmg.LOCK.read_text(encoding="utf-8"))
    version, hashes = lock["cryptography"]
    assert version == dmg.pinned(ROOT / "pyproject.toml")["cryptography"]
    assert len(hashes) > 1  # the wheels and the sdist


def test_source_build_needs_rust_and_openssl(dmg, tmp_path):
    with pytest.raises(SystemExit) as e:
        dmg.source_build_env({"PATH": str(tmp_path)}, tmp_path)
    assert "cargo" in str(e.value) and "OPENSSL_DIR" in str(e.value)


def test_source_build_links_openssl_statically_and_remaps_paths(dmg, tmp_path):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cargo = bin_dir / "cargo"
    cargo.write_text("#!/bin/sh\n")
    cargo.chmod(0o755)
    openssl = tmp_path / "openssl"
    (openssl / "include" / "openssl").mkdir(parents=True)
    root = tmp_path / "root"
    env = dmg.source_build_env({"PATH": str(bin_dir), "OPENSSL_DIR": str(openssl)}, root)
    assert env["OPENSSL_STATIC"] == "1"
    assert env["MACOSX_DEPLOYMENT_TARGET"] == "14.0"
    assert f"--remap-path-prefix={root}=." in env["RUSTFLAGS"]
    assert f"-ffile-prefix-map={root}=." in env["CFLAGS"]


def test_release_workflow_builds_an_intel_dmg_that_cannot_block_the_release():
    text = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    assert "runner: macos-15-intel" in text
    assert "dmg: Freefall-macOS-intel.dmg" in text
    assert "continue-on-error" not in text  # scripts/ci/gate.py forbids it
    assert "needs.dmg.result != 'cancelled'" in text
    assert "the Apple silicon DMG was not built" in text
    assert "brew install openssl@3" in text
