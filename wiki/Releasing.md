# Releasing ZP control

## Build and test

1. Set one stable `major.minor.patch` version in `ZPControl/Cargo.toml`, the lockfiles, `package.json` and the download guide. Each part must be a whole number from 0 to 65535.
2. Start from a clean checkout. [Build and test both editions](Building.md). Check the portable app and the installed copy with `--self-check`. Test installation, upgrade and removal in an isolated Windows account or VM.
3. Create `ZP-control-Windows-x64.zip` from the complete `build\ZP control` folder. Use `build\ZP-control-Setup.exe` for the installed edition. Keep the two outputs separate.
4. Calculate the final installer’s SHA-256 after any Windows publisher signing. Transfer only the reviewed installer, expected hash and signing script to the signing host. Keep the private key off the build machine and outside Git.

## Sign the update

Use [sign-update.py](../tools/sign-update.py) with Python 3 and OpenSSL 3 on the signing host. Supply the actual version, private key path and expected installer hash.

```sh
python3 sign-update.py "$version" ZP-control-Setup.exe --key "$key_file" --sha256 "$expected_hash"
```

The script writes `update.json` beside the installer. It signs four ASCII lines, each terminated by a single LF, including the last line.

```text
ZP-control/windows-x64/setup
<version without v>
<decimal installer size in bytes>
<lowercase SHA-256 of the entire installer>
```

The manifest contains `version`, `size`, `sha256` and a base64 Ed25519 `signature`. The installed edition checks it against the public key in [updates.rs](../ZPControl/src/updates.rs). It constructs the download path from the signed version and the fixed repository. It only installs newer stable versions and checks the downloaded bytes again just before starting Setup. Setup restarts the installed app on success.

Copy the manifest back. Verify the pair using a trusted build of the installed edition on Windows. This offline command only reads the two files. It returns exit code 0 on success.

```powershell
$check = Start-Process -FilePath '.\build\installed\ZP control\ZP control.exe' `
    -ArgumentList '--verify-update update.json ZP-control-Setup.exe' `
    -WorkingDirectory (Get-Location).Path -Wait -PassThru
if ($check.ExitCode) { throw 'Signature or installer verification failed' }
```

The project signature protects automatic updates. Windows publisher signing is a separate step. A fork needs its own release key and repository URL before distributing an installer. Replacing the public key without a transition release prevents existing installations from accepting the new signatures.

## Changelog

Start the release notes with a **Changelog** heading and link the previous tag. Describe the changes since that version, credit contributors and link the relevant commits or issues. Group related changes when there are several. Include a separate upgrade note only if people need to do something. Keep routine setup instructions in [Getting started](Getting-started.md).

## Publish

Tag the tested commit as `v<version>`. Prepare a draft GitHub release with the installer, portable ZIP, `update.json`, corresponding FFmpeg source archive and `SHA256SUMS.txt`. Verify all draft assets and publish it as the latest stable release. Keep published files immutable. Use a newer version to distribute a correction.

Check the two download links in the README and the public [update manifest](https://github.com/heavy333/ZP-control/releases/latest/download/update.json). Verify a fresh download and test an upgrade from the previous installed version when one is available.

After checking the public downloads, run `node tools/downloads.mjs` from the repository root with Node.js 22.13 or newer. Review and commit `resources/Downloads.svg` to update the [downloads chart](../README.md#downloads). It shows up to ten recent stable releases. The badges count each Windows package across all releases and refresh separately.

[Build instructions](Building.md) · [Wiki](Home.md)
