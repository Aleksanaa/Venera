"""Exercise the build command's public command line and release packaging."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


BUILD = Path(__file__).resolve().parents[1] / "build"
SOURCE = BUILD.parent.parent


class BuildCommandTests(unittest.TestCase):
    def test_installer_packages_socket_driver_and_notices(self):
        xorriso = shutil.which("xorriso")
        self.assertIsNotNone(xorriso, "Run with xorriso on PATH (nix develop).")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = SOURCE
            for name in ("scripts/build", "scripts/fetch-viosock.sh",
                         "docs/third-party/viosock-LICENSE.txt",
                         "docs/third-party/viosock-lib-LICENSE.txt",
                         "docs/third-party/nlohmann-json-LICENSE.txt"):
                destination = root / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source / name, destination)
            for name in ("cmake/fetch-winkits.sh", "icd/build.sh"):
                destination = root / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_text("#!/bin/sh\nexit 0\n")
                destination.chmod(0o755)
            msi_builder = root / "setup/viosock-msi/build.sh"
            msi_builder.parent.mkdir(parents=True)
            msi_builder.write_text('''#!/bin/sh
set -eu
test "$#" -eq 0
test -s build/viosock/package/viosock.inf
mkdir -p build/release
msi=build/release/venera-viosock-0.1.302-x64.msi
if test -e "$msi"; then
    printf 'second MSI database' > "$msi"
else
    printf 'standalone viosock MSI fixture' > "$msi"
fi
''')
            msi_builder.chmod(0o755)
            bindir = root / "bin"
            bindir.mkdir()
            commands = {
                "cmake": '''#!/bin/sh
set -eu
case "$*" in
  '-S . -B build/win '*) ;;
  *) exit 0 ;;
esac
for arg; do
    case "$arg" in
        -DVENERA_VIOSOCK_MSI=*) msi=${arg#*=} ;;
    esac
done
mkdir -p build/win/setup
printf '1.2.3' > build/win/setup/version.txt
printf 'installer + ' > build/win/setup/venera-setup.exe
cat "$msi" >> build/win/setup/venera-setup.exe
''',
                "xorriso": '''#!/usr/bin/env python3
import os, pathlib, sys
args = sys.argv[1:]
if '-indev' in args and pathlib.Path(args[args.index('-indev') + 1]).name == 'virtio-win-0.1.302.iso':
    for i, arg in enumerate(args):
        if arg == '-extract':
            path = pathlib.Path(args[i + 2])
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('upstream ' + pathlib.Path(args[i + 1]).name)
else:
    os.execv(os.environ['REAL_XORRISO'], [os.environ['REAL_XORRISO'], *args])
''',
                "curl": "#!/bin/sh\nexit 0\n",
                "openssl": "#!/bin/sh\nexit 0\n",
                "osslsigncode": "#!/bin/sh\nexit 0\n",
            }
            for name, contents in commands.items():
                command = bindir / name
                command.write_text(contents)
                command.chmod(0o755)
            cache = root / "build/viosock-cache"
            cache.mkdir(parents=True)
            with (cache / "virtio-win-0.1.302.iso").open("wb") as archive:
                archive.truncate(877373440)
            (cache / "microsoft-root-2010.crt").write_text("certificate")
            certificate = root / "signing.pfx"
            certificate.touch()
            env = dict(os.environ, PATH=f"{bindir}:{os.environ['PATH']}",
                       VENERA_KMD_SIGN_PFX=str(certificate), REAL_XORRISO=xorriso)
            result = subprocess.run([str(root / "scripts/build"), "installer"],
                                    cwd=root, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            package = root / "build/viosock/package"
            self.assertEqual(sorted(p.name for p in package.iterdir()), sorted([
                "viosock.inf", "viosock.cat", "viosock.sys", "viosocklib_x64.dll",
                "viosocklib_x86.dll", "viosockwspsvc.exe", "LICENSE.txt",
                "viosock-LICENSE.txt", "viosock-lib-LICENSE.txt"]))
            release = root / "build/release"
            expected = {
                "venera-setup-1.2.3.exe": b"installer + standalone viosock MSI fixture",
                "venera-viosock-0.1.302-x64.msi": b"standalone viosock MSI fixture",
                "virtio-win-LICENSE.txt": b"upstream virtio-win_license.txt",
            }
            for notice in ("viosock-LICENSE.txt", "viosock-lib-LICENSE.txt",
                           "nlohmann-json-LICENSE.txt"):
                expected[notice] = (source / "docs/third-party" / notice).read_bytes()
            for name, contents in expected.items():
                with self.subTest(release_file=name):
                    self.assertEqual((release / name).read_bytes(), contents)

            extracted = root / "iso-contents"
            result = subprocess.run([xorriso, "-osirrox", "on", "-indev",
                                     str(release / "venera-setup-1.2.3.iso"),
                                     "-extract", "/", str(extracted)],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual({p.name: p.read_bytes() for p in extracted.iterdir()}, expected)

            msi_builder.write_text("#!/bin/sh\nexit 0\n")
            result = subprocess.run([str(root / "scripts/build"), "installer"],
                                    cwd=root, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("Standalone VirtIO socket MSI is missing or empty:", result.stderr)

    def test_wim_transport_profiles(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            raw = root / "raw package"
            raw.mkdir()
            files = {name: f"upstream {name}".encode() for name in (
                "viosock.inf", "viosock.cat", "viosock.sys", "viosocklib_x64.dll",
                "viosocklib_x86.dll", "viosockwspsvc.exe", "LICENSE.txt",
                "viosock-LICENSE.txt", "viosock-lib-LICENSE.txt")}
            for name, data in files.items():
                (raw / name).write_bytes(data)
            msi = root / "input transport.msi"
            msi.write_bytes(b"standalone viosock MSI fixture\x00\xff")

            # Reuse the output directory across profiles, as a CMake reconfiguration would.
            for msi_input, expected in (("", files), (msi, {
                "venera-viosock-0.1.302-x64.msi": b"standalone viosock MSI fixture\x00\xff"
            }), ("", files)):
                with self.subTest(msi=bool(msi_input)):
                    result = subprocess.run([
                        "cmake", f"-DSOURCE_DIR={SOURCE}", f"-DOUT_DIR={root}",
                        "-DVERSION=0.2.4", "-DGIT=git", "-DWIMLIB=wimlib-imagex",
                        f"-DVIOSOCK_DIR={raw}", f"-DVIOSOCK_MSI={msi_input}",
                        "-P", str(SOURCE / "setup/payload.cmake"),
                    ], capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    extracted = root / "wim-contents"
                    result = subprocess.run([
                        "wimlib-imagex", "apply", str(root / "payload.wim"), "1", str(extracted)
                    ], capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual({p.name: p.read_bytes() for p in
                                      (extracted / "viosock").iterdir()}, expected)
                    shutil.rmtree(extracted)

    def test_help_from_another_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run([str(BUILD), "--help"], cwd=directory,
                                    capture_output=True, text=True)
        self.assertEqual(result.returncode, 0)
        self.assertIn("Usage: nix develop -c scripts/build [all|installer|workbench|check]",
                      result.stdout)

    def test_unknown_target(self):
        result = subprocess.run([str(BUILD), "unknown"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("Unknown build target: unknown\n", result.stderr)

    def test_installer_certificate_validation(self):
        with tempfile.TemporaryDirectory() as directory:
            for certificate in (None, f"{directory}/missing.pfx"):
                env = dict(os.environ)
                env.pop("VENERA_KMD_SIGN_PFX", None)
                if certificate is not None:
                    env["VENERA_KMD_SIGN_PFX"] = certificate
                for arguments in ([], ["installer"], ["all"]):
                    with self.subTest(certificate=certificate, arguments=arguments):
                        result = subprocess.run([str(BUILD), *arguments], cwd=directory,
                                                env=env, capture_output=True, text=True)
                        self.assertEqual(result.returncode, 1)
                        self.assertEqual(result.stderr,
                                         "Set VENERA_KMD_SIGN_PFX to an existing test-signing PFX file.\n")
                        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
