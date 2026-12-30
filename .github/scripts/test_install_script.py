"""scripts/install.sh installs a download only after verifying who built it."""

import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
INSTALL = ROOT / "scripts/install.sh"
CHECK = ROOT / ".github/scripts/check-signatures.sh"
SIGNER = ROOT / ".github/scripts/minisign.sh"
VERSION = "9.9.9"
NAME = f"purepoint-{VERSION}-x86_64-unknown-linux-musl"
BASE = f"https://github.com/2witstudios/PurePoint/releases/download/v{VERSION}"
SYSTEM_PATH = "/usr/bin:/bin:/usr/sbin:/sbin"


def openssl():
    for candidate in (shutil.which("openssl"), "/opt/homebrew/bin/openssl", "/usr/local/bin/openssl"):
        if candidate and Path(candidate).exists():
            version = subprocess.run([candidate, "version"], capture_output=True, text=True).stdout
            if re.match(r"OpenSSL (?![01]\.)", version):
                return candidate
    return None


OPENSSL = openssl()


def write_executable(path, text):
    path.write_text(text)
    path.chmod(0o755)


@unittest.skipUnless(OPENSSL, "needs OpenSSL 3 or later")
class InstallScriptTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp(prefix="install-test-"))
        self.addCleanup(shutil.rmtree, self.work)
        self.bin = self.work / "bin"
        self.bin.mkdir()
        os.symlink(OPENSSL, self.bin / "openssl")
        self.release = self.work / "release"
        self.release.mkdir()
        self.home = self.work / "home"
        self.home.mkdir()
        self.key = self.work / "release.pem"
        self.public_key = self.sign_tool("keygen", self.key).strip()
        self.script = self.work / "install.sh"
        self.script.write_text(INSTALL.read_text().replace(
            self.embedded_key(), self.public_key))

        write_executable(self.bin / "uname", '#!/bin/sh\ncase "$1" in -s) echo Linux ;; -m) echo x86_64 ;; esac\n')
        # Serves release URLs from the local release directory; anything else 404s.
        write_executable(self.bin / "curl", f"""#!/bin/sh
url= out=
while [ $# -gt 0 ]; do
    case "$1" in -o) out=$2; shift ;; -*) ;; *) url=$1 ;; esac
    shift
done
case "$url" in {BASE}/*) file="{self.release}/${{url#{BASE}/}}" ;; *) exit 22 ;; esac
[ -f "$file" ] || exit 22
cp "$file" "$out"
""")
        self.build_archive(b"#!/bin/sh\necho pu\n")

    def embedded_key(self):
        for line in INSTALL.read_text().splitlines():
            if line.startswith("RELEASE_PUBLIC_KEY="):
                return line.split('"')[1]
        self.fail("install.sh embeds no RELEASE_PUBLIC_KEY")

    def sign_tool(self, *args):
        env = {**os.environ, "PATH": f"{self.bin}:{SYSTEM_PATH}"}
        return subprocess.run(["bash", str(SIGNER), *map(str, args)], check=True,
                              capture_output=True, text=True, env=env).stdout

    def build_archive(self, pu_body):
        stage = self.work / "stage" / NAME
        shutil.rmtree(stage.parent, ignore_errors=True)
        stage.mkdir(parents=True)
        for binary, body in (("pu", pu_body), ("pu-engine", b"#!/bin/sh\necho engine\n")):
            (stage / binary).write_bytes(body)
        archive = self.release / f"{NAME}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(stage, arcname=NAME)
        self.write_checksum()
        return archive

    def write_checksum(self):
        archive = self.release / f"{NAME}.tar.gz"
        digest = subprocess.run([OPENSSL, "dgst", "-sha256", "-r", str(archive)], check=True,
                                capture_output=True, text=True).stdout.split()[0]
        (self.release / f"{NAME}.tar.gz.sha256").write_text(f"{digest}  {NAME}.tar.gz\n")

    def sign(self, key=None):
        self.sign_tool("sign", key or self.key, self.release / f"{NAME}.tar.gz")

    def install(self, **env):
        environment = {
            "HOME": str(self.home), "PATH": f"{self.bin}:{SYSTEM_PATH}",
            "PU_VERSION": VERSION, "PU_INSTALL_DIR": str(self.home / "bin"), **env,
        }
        return subprocess.run(["sh", str(self.script)], capture_output=True, text=True, env=environment)

    def assertInstalled(self, result):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.home / "bin/pu").exists())
        self.assertTrue((self.home / "bin/pu-engine").exists())

    def assertRefused(self, result, message):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse((self.home / "bin").exists())

    def test_installs_a_correctly_signed_release(self):
        self.sign()
        result = self.install()
        self.assertInstalled(result)
        self.assertIn("verified release signature", result.stdout)

    def test_signatures_verify_with_minisign_when_it_is_installed(self):
        minisign = shutil.which("minisign")
        if not minisign:
            self.skipTest("minisign not installed")
        self.sign()
        archive = self.release / f"{NAME}.tar.gz"
        subprocess.run([minisign, "-Vm", str(archive), "-P", self.public_key], check=True, capture_output=True)
        os.symlink(minisign, self.bin / "minisign")
        self.assertInstalled(self.install())

    def test_refuses_an_archive_changed_after_signing(self):
        self.sign()
        self.build_archive(b"#!/bin/sh\necho replaced\n")
        self.assertRefused(self.install(), "signature check failed")

    def test_refuses_a_signature_from_another_key(self):
        other = self.work / "other.pem"
        self.sign_tool("keygen", other)
        self.sign(other)
        self.assertRefused(self.install(), "signature check failed")

    def test_refuses_an_edited_trusted_comment(self):
        self.sign()
        signature = self.release / f"{NAME}.tar.gz.minisig"
        lines = signature.read_text().splitlines()
        lines[2] = lines[2].replace("hashed", "hashed\tedited")
        signature.write_text("\n".join(lines) + "\n")
        self.assertRefused(self.install(), "signature check failed")

    def test_refuses_an_unsigned_release(self):
        result = self.install()
        self.assertRefused(result, "could not verify")
        last = result.stderr.strip().splitlines()[-1]
        self.assertIn("GitHub gave no signature for this release", last)
        self.assertNotIn("OpenSSL", last)

    def test_a_signature_that_did_not_arrive_is_not_called_missing(self):
        self.sign()
        self.stub_curl("exit 28", "*.minisig")
        result = self.install()
        self.assertRefused(result, "its signature could not be downloaded: GitHub sent nothing for 30 seconds")
        self.assertNotIn("gave no signature", result.stderr)

    def test_says_what_checking_a_signature_takes(self):
        self.sign()
        (self.bin / "openssl").unlink()
        write_executable(self.bin / "openssl", "#!/bin/sh\necho OpenSSL 1.1.1\n")
        # Everything the system has, but no minisign.
        for folder in SYSTEM_PATH.split(":"):
            for tool in Path(folder).glob("*"):
                if tool.name != "minisign" and not os.path.lexists(self.bin / tool.name):
                    os.symlink(tool, self.bin / tool.name)
        self.assertRefused(self.install(PATH=str(self.bin)), "takes minisign or OpenSSL 3, and neither is installed")

    def test_unpacks_as_root_without_the_packers_user(self):
        """Root's tar in a container can't give files to a user that isn't there."""
        self.sign()
        real = shutil.which("tar", path=SYSTEM_PATH)
        write_executable(self.bin / "tar", f"""#!/bin/sh
case " $* " in *" --no-same-owner "*) exec {real} "$@" ;; esac
echo "tar: pu: Cannot change ownership to uid 1001, gid 1001: Invalid argument" >&2
exit 2
""")
        self.assertInstalled(self.install())

    def test_opt_out_installs_an_unsigned_release_with_a_warning(self):
        result = self.install(PU_INSTALL_SKIP_VERIFY="1")
        self.assertInstalled(result)
        self.assertIn("PU_INSTALL_SKIP_VERIFY=1", result.stderr)

    def test_opt_out_never_overrides_a_failed_signature(self):
        self.sign()
        self.build_archive(b"#!/bin/sh\necho replaced\n")
        self.assertRefused(self.install(PU_INSTALL_SKIP_VERIFY="1"), "signature check failed")

    def test_gh_attestation_alone_verifies_an_unsigned_release(self):
        write_executable(self.bin / "gh", '#!/bin/sh\n[ "$1" = auth ] && exit 0\n[ "$1 $2" = "attestation verify" ] && exit 0\nexit 1\n')
        result = self.install()
        self.assertInstalled(result)
        self.assertIn("verified build provenance", result.stdout)

    def test_failed_gh_attestation_is_fatal_even_with_a_good_signature(self):
        self.sign()
        write_executable(self.bin / "gh", '#!/bin/sh\n[ "$1" = auth ] && exit 0\nexit 1\n')
        self.assertRefused(self.install(PU_INSTALL_SKIP_VERIFY="1"), "gh attestation verify failed")

    def test_signed_out_gh_is_skipped(self):
        self.sign()
        write_executable(self.bin / "gh", "#!/bin/sh\nexit 1\n")
        self.assertInstalled(self.install())

    def stub_curl(self, body, asked="*.tar.gz"):
        """A curl that counts its calls for the file `asked`, then runs `body`."""
        calls = self.work / "calls"
        stub = (self.bin / "curl").read_text().replace(
            'case "$url" in', f'case "$url" in {asked}) echo >> "{calls}"; {body} ;; esac\ncase "$url" in', 1)
        write_executable(self.bin / "curl", stub)
        write_executable(self.bin / "sleep", "#!/bin/sh\n")
        return lambda: len(calls.read_text().splitlines())

    def test_a_stalled_download_is_tried_three_times_then_fails_with_the_reason(self):
        self.sign()
        tries = self.stub_curl("exit 28")
        result = self.install()
        self.assertRefused(result, "could not download PurePoint 9.9.9: GitHub sent nothing for 30 seconds")
        self.assertEqual(tries(), 3)
        self.assertTrue(result.stderr.strip().splitlines()[-1].startswith("install.sh: "))

    def test_a_download_that_recovers_installs(self):
        self.sign()
        tries = self.stub_curl(f'[ "$(wc -l < "{self.work}/calls")" -ge 2 ] || exit 28')
        self.assertInstalled(self.install())
        self.assertEqual(tries(), 2)

    def test_a_missing_release_is_not_tried_again(self):
        tries = self.stub_curl("exit 22")
        self.assertRefused(self.install(), "GitHub has no such file")
        self.assertEqual(tries(), 1)

    def test_curl_gives_up_on_a_download_that_receives_nothing(self):
        write_executable(self.bin / "curl", '#!/bin/sh\necho "$*" >&2\nexit 22\n')
        self.assertIn("--connect-timeout 30 --speed-limit 1 --speed-time 30", self.install().stderr)

    def latest(self, version):
        """Serve `version` as the latest release."""
        (self.work / "latest.json").write_text(f'{{"tag_name": "v{version}"}}\n')
        stub = (self.bin / "curl").read_text().replace(
            'case "$url" in', f'case "$url" in */releases/latest) cp "{self.work}/latest.json" "$out"; exit 0 ;; esac\ncase "$url" in', 1)
        write_executable(self.bin / "curl", stub)

    def test_the_latest_version_already_running_installs_nothing(self):
        self.sign()
        self.latest(VERSION)
        result = self.install(PU_VERSION="", PU_RUNNING_VERSION=VERSION)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("already up to date", result.stdout)
        self.assertFalse((self.home / "bin").exists())

    def test_an_older_running_version_is_updated_and_says_each_step(self):
        self.sign()
        self.latest(VERSION)
        result = self.install(PU_VERSION="", PU_RUNNING_VERSION="9.9.8")
        self.assertInstalled(result)
        lines = result.stdout.splitlines()
        self.assertLess(lines.index(f"downloading {NAME}"), lines.index(f"installing purepoint {VERSION}"))

    def check_signatures(self, minisign):
        """check-signatures.sh as it stands in a repository whose install.sh has our key."""
        scripts = self.work / "repo/.github/scripts"
        scripts.mkdir(parents=True, exist_ok=True)
        (self.work / "repo/scripts").mkdir(exist_ok=True)
        shutil.copy(CHECK, scripts)
        shutil.copy(self.script, self.work / "repo/scripts")
        write_executable(self.bin / "minisign", minisign)
        return subprocess.run(["bash", str(scripts / CHECK.name), str(self.release)], capture_output=True,
                              text=True, env={"PATH": f"{self.bin}:{SYSTEM_PATH}"})

    def test_a_release_is_checked_with_minisign_and_with_openssl(self):
        accepts, refuses = "#!/bin/sh\nexit 0\n", "#!/bin/sh\nexit 1\n"
        unsigned = self.check_signatures(accepts)
        self.assertEqual(unsigned.returncode, 1)
        self.assertIn("every release is signed", unsigned.stdout)
        self.sign()
        good = self.check_signatures(accepts)
        self.assertEqual(good.returncode, 0, good.stdout + good.stderr)
        self.assertIn("accept all 1 signatures", good.stdout)
        by_minisign = self.check_signatures(refuses)
        self.assertEqual(by_minisign.returncode, 1)
        self.assertIn(f"minisign refuses {NAME}.tar.gz", by_minisign.stdout)
        self.assertNotIn("OpenSSL check refuses", by_minisign.stdout)
        self.build_archive(b"#!/bin/sh\necho replaced\n")
        by_openssl = self.check_signatures(accepts)
        self.assertEqual(by_openssl.returncode, 1)
        self.assertIn(f"OpenSSL check refuses {NAME}.tar.gz", by_openssl.stdout)

    def test_checking_a_release_never_runs_the_installer(self):
        self.sign()
        self.script.write_text(self.script.read_text().replace("openssl_can_verify", "has_openssl_3"))
        result = self.check_signatures("#!/bin/sh\nexit 0\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("install.sh has changed", result.stdout)
        self.assertFalse((self.home / "bin").exists())

    @unittest.skipUnless(shutil.which("minisign"), "minisign not installed")
    def test_minisign_itself_accepts_a_release(self):
        self.sign()
        result = self.check_signatures(f'#!/bin/sh\nexec {shutil.which("minisign")} "$@"\n')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
