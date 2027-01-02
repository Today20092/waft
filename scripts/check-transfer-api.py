"""Check the remaining transfer exceptions on every PR (ADR 0026). Python 3.11+."""

import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CORE = ROOT / "crates/waft-core"
# Retire each exception with the corresponding migration in #843.
CARRIERS = {"peerdrop", "iroh", "localsend", "wormhole"}
LEGACY = {"iroh", "iroh-blobs", "iroh-mdns-address-lookup", "iroh-dns", "iroh-base"}
# The SDK and its adapter crates that Waft uses, all as released on crates.io.
UPSTREAM = {"peerdrop", "peerdrop-wormhole"}


def carriers(source):
    # Include inline modules and cfg-gated declarations for other platforms.
    code = re.sub(r"//[^\n]*|/\*.*?\*/", "", source, flags=re.S)
    return set(re.findall(r"\bmod\s+(?:r#)?(\w+)\s*[;{]", code))


def dependencies(manifest):
    for group in [manifest, *manifest.get("target", {}).values()]:
        for kind in ("dependencies", "build-dependencies", "dev-dependencies"):
            for alias, spec in group.get(kind, {}).items():
                spec = spec if isinstance(spec, dict) else {}
                yield spec.get("package", alias).replace("_", "-").lower(), spec


def check_dependency(name, spec, core):
    if name in UPSTREAM:
        if not core or {"git", "path", "registry", "workspace"} & spec.keys():
            return f"Use the {name} release from crates.io, in waft-core"
    elif name.startswith(("iroh", "localsend", "local-send", "wormhole", "magic-wormhole", "sendme", "peerdrop-")):
        if not core or name not in LEGACY:
            return f"Route {name} through PeerDrop (ADR 0026)"
    return None


class TransferAPI(unittest.TestCase):
    def test_carrier_boundary(self):
        source = (CORE / "src/transfer/carrier.rs").read_text("utf-8")
        self.assertEqual(carriers(source), CARRIERS, "Update #843 when retiring a Carrier. Add new adapters upstream.")

    def test_workspace_dependencies(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))
        for patches in workspace.get("patch", {}).values():
            for alias, spec in patches.items():
                name = spec.get("package", alias) if isinstance(spec, dict) else alias
                self.assertNotIn(name, UPSTREAM, "Do not patch the released SDK")
        for pattern in workspace["workspace"]["members"]:
            for member in ROOT.glob(pattern):
                manifest = tomllib.loads((member / "Cargo.toml").read_text("utf-8"))
                deps = list(dependencies(manifest))
                if member == CORE:
                    self.assertIn("peerdrop", manifest["dependencies"])
                for name, spec in deps:
                    with self.subTest(member=member.name, dependency=name):
                        self.assertIsNone(check_dependency(name, spec, member == CORE))

    def test_new_adapters_and_local_overrides(self):
        self.assertEqual(carriers("// mod old;\npub(super) mod new {}"), {"new"})
        manifest = tomllib.loads('[target."cfg(unix)".dependencies]\nx = { package = "magic-wormhole" }')
        [(name, spec)] = dependencies(manifest)
        self.assertTrue(check_dependency(name, spec, True))
        self.assertTrue(check_dependency("peerdrop", {"path": "../peerdrop"}, True))
        self.assertTrue(check_dependency("iroh", {}, False))
        self.assertTrue(check_dependency("peerdrop", {"git": "https://github.com/Today20092/peerdrop"}, True))
        self.assertTrue(check_dependency("peerdrop", {"workspace": True}, True))
        self.assertTrue(check_dependency("peerdrop-new", {}, True))
        self.assertTrue(check_dependency("peerdrop-wormhole", {}, False))
        self.assertIsNone(check_dependency("peerdrop-wormhole", {"version": "0.1.0"}, True))


if __name__ == "__main__":
    unittest.main()
