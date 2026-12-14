import importlib.machinery
import importlib.util
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import warnings
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("check-apk-inventory.py")
loader = importlib.machinery.SourceFileLoader("check_apk_inventory", str(SCRIPT))
spec = importlib.util.spec_from_loader("check_apk_inventory", loader)
inventory = importlib.util.module_from_spec(spec)
loader.exec_module(inventory)


def program_header(p_type, flags, offset, vaddr, filesz, memsz, align):
    return struct.pack(
        "<IIQQQQQQ", p_type, flags, offset, vaddr, offset, filesz, memsz, align
    )


def native_elf(align=0x4000, interp=None, with_load=True, machine=183):
    phdrs = []
    extra = b""
    if with_load:
        phdrs.append(program_header(1, 5, 0, 0, 0x1000, 0x1000, align))
    if interp is not None:
        interp_data = interp.encode() + b"\0"
        phdrs.append(
            program_header(
                3, 4, 0x200, 0x200, len(interp_data), len(interp_data), 1
            )
        )
        extra = interp_data
    if not phdrs:
        phdrs.append(program_header(0x6474E551, 6, 0, 0, 0, 0, 16))
    ident = b"\x7fELF" + bytes([2, 1, 1, 0]) + b"\0" * 8
    header = ident + struct.pack(
        "<HHIQQQIHHHHHH",
        3,
        machine,
        1,
        0,
        64,
        0xFC0,
        0,
        64,
        56,
        len(phdrs),
        64,
        1,
        0,
    )
    data = header + b"".join(phdrs)
    if extra:
        data = data.ljust(0x200, b"\0") + extra
    # Supply the LOAD file span and a real null section header for older readelf.
    return data.ljust(0x1000, b"\0")


class CheckApkInventory(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def make_apk(
        self,
        *,
        name="app.apk",
        libs=None,
        extra=None,
        duplicates=None,
        compression=zipfile.ZIP_DEFLATED,
    ):
        path = self.root / name
        if libs is None:
            libs = {lib: native_elf() for lib in inventory.REQUIRED}
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            with zipfile.ZipFile(path, "w", compression=compression) as zf:
                zf.writestr("AndroidManifest.xml", b"manifest")
                for lib_name, data in libs.items():
                    zf.writestr(f"lib/arm64-v8a/{lib_name}", data)
                for entry_name, data in (extra or {}).items():
                    zf.writestr(entry_name, data)
                for entry_name, data in (duplicates or {}).items():
                    zf.writestr(entry_name, data)
        return path

    def run_check(self, apk, env=None):
        return subprocess.run(
            [sys.executable, str(SCRIPT), str(apk)],
            capture_output=True,
            text=True,
            env=env,
        )

    def assert_fails(self, result, expected):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(expected, result.stdout)

    def test_valid_apk_passes(self):
        result = self.run_check(self.make_apk())
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("inventory ok", result.stdout)

    def test_approved_executable_is_allowed(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED}
        libs["libffmpeg.so"] = native_elf(interp="/system/bin/linker64")
        result = self.run_check(self.make_apk(libs=libs))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_missing_required_fpcalc_fails(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED if lib != "libfpcalc.so"}
        result = self.run_check(self.make_apk(libs=libs))
        self.assert_fails(result, "missing libfpcalc.so")

    def test_duplicate_zip_entry_fails(self):
        apk = self.make_apk(
            duplicates={
                "lib/arm64-v8a/libffmpeg.so": native_elf(),
            }
        )
        result = self.run_check(apk)
        self.assert_fails(result, "duplicate ZIP entry")

    def test_malformed_native_path_fails(self):
        apk = self.make_apk(
            extra={
                "lib/arm64-v8a/sub/libffmpeg.so": native_elf(),
                "lib/arm64-v8a/../libescape.so": native_elf(),
            }
        )
        result = self.run_check(apk)
        self.assert_fails(result, "malformed native library path")
        self.assertIn("malformed ZIP entry path", result.stdout)

    def test_unexpected_abi_fails(self):
        apk = self.make_apk(extra={"lib/x86_64/libother.so": native_elf()})
        result = self.run_check(apk)
        self.assert_fails(result, "unexpected ABIs")

    def test_corrupt_elf_fails(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED}
        libs["libssl_python.so"] = b"\x7fELFnot a real elf"
        result = self.run_check(self.make_apk(libs=libs))
        self.assert_fails(result, "truncated ELF64 header")

    def test_readelf_nonzero_fails(self):
        fake_bin = self.root / "bin"
        fake_bin.mkdir()
        fake_readelf = fake_bin / "readelf"
        fake_readelf.write_text("#!/bin/sh\necho simulated readelf failure >&2\nexit 1\n")
        fake_readelf.chmod(0o755)
        env = os.environ.copy()
        env["PATH"] = str(fake_bin)
        result = self.run_check(self.make_apk(), env=env)
        self.assert_fails(result, "readelf exited 1")

    def test_readelf_empty_output_fails_for_no_load(self):
        fake_bin = self.root / "bin"
        fake_bin.mkdir()
        fake_readelf = fake_bin / "readelf"
        fake_readelf.write_text("#!/bin/sh\nexit 0\n")
        fake_readelf.chmod(0o755)
        env = os.environ.copy()
        env["PATH"] = str(fake_bin)
        result = self.run_check(self.make_apk(), env=env)
        self.assert_fails(result, "no LOAD program header")

    def test_elf_without_load_header_fails(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED}
        libs["libcrypto_python.so"] = native_elf(with_load=False)
        result = self.run_check(self.make_apk(libs=libs))
        self.assert_fails(result, "no LOAD program header")

    def test_unaligned_load_segment_fails(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED}
        libs["libpython3.14.so"] = native_elf(align=0x1000)
        result = self.run_check(self.make_apk(libs=libs))
        self.assert_fails(result, "LOAD alignment 0x1000 < 0x4000")

    def test_wrong_architecture_elf_fails(self):
        libs = {lib: native_elf() for lib in inventory.REQUIRED}
        libs["libburrata_android_lib.so"] = native_elf(machine=62)
        result = self.run_check(self.make_apk(libs=libs))
        self.assert_fails(result, "is not AArch64")

    def test_unapproved_executable_fails(self):
        apk = self.make_apk(
            extra={
                "lib/arm64-v8a/libevil.so": native_elf(
                    interp="/system/bin/linker64"
                )
            }
        )
        result = self.run_check(apk)
        self.assert_fails(result, "unapproved executable helper")

    def test_non_zip_file_fails(self):
        path = self.root / "not.apk"
        path.write_bytes(b"not a zip")
        result = self.run_check(path)
        self.assert_fails(result, "cannot inspect APK")


if __name__ == "__main__":
    unittest.main()
