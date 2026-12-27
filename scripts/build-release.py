#!/usr/bin/env python3
"""Build the release zip locally or publish it.

Run after building the plugin (``./build.sh``) and the portable builder
(``./scripts/build-builder.sh``):

    python3 scripts/build-release.py
    python3 scripts/build-release.py --build-plugin --build-builder
    python3 scripts/build-release.py --out-dir release

Publishing uses the GitHub Releases API or the Forgejo API. Authentication
comes from FORGEJO_TOKEN, GITHUB_TOKEN, GH_TOKEN, or
EXTENDED_RADIOS_RELEASE_TOKEN in the environment, or from a chmod 600 file at
~/.config/extended-radios/release-token. The backend is selected from the
origin remote unless --backend is given. You can override the GitHub target
with GITHUB_API_URL and GITHUB_REPOSITORY, and the Forgejo target with
FORGEJO_URL and FORGEJO_REPO.

Output:

    release/
      extended-radios-<version>.zip
      extended-radios-<version>/
        extended-radios.asi
        extended-radios.ini
        extended-radios-builder.exe
        README.txt
        LICENSE

The zip has one top-level folder. The folder holds the VISE plugin, its INI
file, the portable desktop app, the release instructions, and the license.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKEN_ENV_VARS = (
    "FORGEJO_TOKEN",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "EXTENDED_RADIOS_RELEASE_TOKEN",
)
TOKEN_FILE = Path.home() / ".config" / "extended-radios" / "release-token"
DEFAULT_API_URL = "https://api.github.com"
DEFAULT_UPLOAD_URL = "https://uploads.github.com"
USER_AGENT = "extended-radios-release/1.0"

DEFAULT_BUILDER_EXE = ROOT / "builder" / "portable" / "radios-builder.exe"


def log(message: str) -> None:
    print(message, flush=True)


def read_version() -> str:
    import re
    text = (ROOT / "plugin" / "src" / "plugin.cpp").read_text()
    match = re.search(r'#define EXTENDED_RADIOS_VERSION "([^"]+)"', text)
    if not match:
        raise SystemExit("cannot read version from plugin/src/plugin.cpp")
    return match.group(1)


def write_text(path: Path, text: str, *, crlf: bool = False) -> None:
    if crlf:
        text = text.replace("\r\n", "\n").replace("\n", "\r\n")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def release_memo(version: str) -> str:
    return f"""Extended Radios {version}

Requirements:
- VISE with plugin hook ABI 1.10 or later:
  https://github.com/letilav0/VISE

Install:
1. Install VISE for title build 1.0.2.1.
2. Extract the zip to any folder.
3. Run extended-radios-builder.exe.
4. Follow the steps in the app to add songs, build the bundle, and install it.

Keep enable_plugin_watch = false in vise.ini. This is the VISE default.
"""


def build_release_tree(folder: Path, version: str, builder_exe: Path) -> None:
    if folder.exists():
        shutil.rmtree(folder)
    folder.mkdir(parents=True)

    for name in ("extended-radios.asi", "extended-radios.ini"):
        source = ROOT / "dist" / name
        if not source.is_file() or source.stat().st_size == 0:
            raise SystemExit(
                f"missing clean plugin file {source}; run ./build.sh first"
            )
        shutil.copy2(source, folder / name)

    if not builder_exe.is_file() or builder_exe.stat().st_size == 0:
        raise SystemExit(
            f"missing portable builder executable: {builder_exe}; run ./scripts/build-builder.sh first"
        )
    if builder_exe.read_bytes()[:2] != b"MZ":
        raise SystemExit(f"portable builder is not a Windows executable: {builder_exe}")
    shutil.copy2(builder_exe, folder / "extended-radios-builder.exe")

    write_text(folder / "README.txt", release_memo(version), crlf=True)
    license_path = ROOT / "LICENSE"
    if license_path.is_file():
        shutil.copy2(license_path, folder / "LICENSE")


def write_zip(folder: Path, zip_path: Path, arc_root: str) -> str:
    if zip_path.exists():
        zip_path.unlink()
    files = sorted(
        (path for path in folder.rglob("*") if path.is_file()),
        key=lambda path: path.relative_to(folder.parent).as_posix(),
    )
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for path in files:
            arcname = f"{arc_root}/{path.relative_to(folder).as_posix()}"
            archive.write(path, arcname)
    digest = hashlib.sha256(zip_path.read_bytes()).hexdigest()
    return digest


def git_output(*args: str) -> str:
    result = subprocess.run(
        ["git", *args],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=True,
    )
    return result.stdout.strip()


def github_coordinates() -> tuple[str, str]:
    """Return (api_base_url, owner/repo), with environment overrides."""
    api_base = (os.environ.get("GITHUB_API_URL") or DEFAULT_API_URL).strip().rstrip("/")
    repo = (os.environ.get("GITHUB_REPOSITORY") or "").strip().removesuffix(".git")
    if not repo:
        try:
            remote = git_output("remote", "get-url", "origin")
        except (OSError, subprocess.CalledProcessError) as exc:
            raise SystemExit(
                "--publish cannot derive the GitHub repository from git; "
                "set GITHUB_REPOSITORY"
            ) from exc
        if "://" in remote:
            parsed = urllib.parse.urlparse(remote)
            path = parsed.path.lstrip("/")
        elif ":" in remote:
            _host_part, path = remote.split(":", 1)
        else:
            raise SystemExit(
                f"--publish cannot parse origin remote {remote!r}; "
                "set GITHUB_REPOSITORY"
            )
        repo = path.strip("/").removesuffix(".git")
    if not api_base.startswith(("https://", "http://")):
        raise SystemExit(
            f"invalid GitHub API base: {api_base!r}; set GITHUB_API_URL"
        )
    if repo.count("/") != 1 or not all(repo.split("/")):
        raise SystemExit(
            f"invalid GitHub repository: {repo!r}; set GITHUB_REPOSITORY"
        )
    return api_base, repo


def github_upload_base(api_base: str) -> str:
    override = (os.environ.get("GITHUB_UPLOAD_URL") or "").strip().rstrip("/")
    if override:
        return override
    if api_base == DEFAULT_API_URL:
        return DEFAULT_UPLOAD_URL
    return api_base


def origin_remote() -> str:
    try:
        return git_output("remote", "get-url", "origin")
    except (OSError, subprocess.CalledProcessError):
        return ""


def detect_backend(explicit: str) -> str:
    if explicit in ("github", "forgejo"):
        return explicit
    if os.environ.get("GITHUB_ACTIONS") or os.environ.get("GITHUB_REPOSITORY"):
        return "github"
    if "github.com" in origin_remote():
        return "github"
    return "forgejo"


def forgejo_coordinates() -> tuple[str, str]:
    """Return (base_url, owner/repo), with environment overrides."""
    base_url = (
        os.environ.get("FORGEJO_URL")
        or os.environ.get("EXTENDED_RADIOS_FORGEJO_URL")
        or ""
    ).strip()
    repo = (os.environ.get("FORGEJO_REPO") or "").strip().removesuffix(".git")
    if not base_url or not repo:
        remote = origin_remote()
        if not remote:
            raise SystemExit(
                "--publish cannot derive the Forgejo repository from git; "
                "set FORGEJO_URL and FORGEJO_REPO"
            )
        host = ""
        path = ""
        if "://" in remote:
            parsed = urllib.parse.urlparse(remote)
            host = parsed.hostname or ""
            path = parsed.path.lstrip("/")
        elif ":" in remote and "@" in remote:
            host_part, path = remote.split(":", 1)
            host = host_part.rsplit("@", 1)[-1]
        else:
            raise SystemExit(
                f"--publish cannot parse origin remote {remote!r}; "
                "set FORGEJO_URL and FORGEJO_REPO"
            )
        path = path.strip("/").removesuffix(".git")
        if host.startswith("ssh."):
            host = "git." + host[4:]
        if not base_url:
            base_url = f"https://{host}"
        if not repo:
            repo = path
    base_url = base_url.rstrip("/")
    if not base_url.startswith(("https://", "http://")) or repo.count("/") != 1 or not all(repo.split("/")):
        raise SystemExit(
            f"invalid Forgejo target: url={base_url!r} repo={repo!r}; "
            "set FORGEJO_URL and FORGEJO_REPO"
        )
    return base_url, repo


def release_token() -> str:
    for name in TOKEN_ENV_VARS:
        value = os.environ.get(name, "").strip()
        if value:
            return value
    if TOKEN_FILE.is_file():
        if os.name == "posix":
            mode = TOKEN_FILE.stat().st_mode & 0o777
            if mode & 0o077:
                print(
                    f"warning: token file {TOKEN_FILE} has mode {mode:o}; "
                    f"run chmod 600 {TOKEN_FILE}",
                    file=sys.stderr,
                )
        value = TOKEN_FILE.read_text(encoding="utf-8").strip()
        if value:
            return value
        raise SystemExit(f"token file is empty: {TOKEN_FILE}")
    raise SystemExit(
        "--publish requires FORGEJO_TOKEN, GITHUB_TOKEN, GH_TOKEN, or "
        "EXTENDED_RADIOS_RELEASE_TOKEN in the environment, or a chmod 600 "
        f"token file at {TOKEN_FILE}"
    )


def api_request(
    method: str,
    url: str,
    token: str,
    *,
    data: bytes | None = None,
    headers: dict[str, str] | None = None,
    allow_not_found: bool = False,
) -> bytes | None:
    request_headers = {
        "Authorization": f"Bearer {token}",
        "User-Agent": USER_AGENT,
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
    }
    if headers:
        request_headers.update(headers)
    request = urllib.request.Request(url, data=data, headers=request_headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.read()
    except urllib.error.HTTPError as exc:
        if allow_not_found and exc.code == 404:
            return None
        detail = exc.read(4000).decode("utf-8", "replace").strip()
        raise SystemExit(
            f"GitHub API {method} {url} failed: HTTP {exc.code}: {detail}"
        ) from exc
    except urllib.error.URLError as exc:
        raise SystemExit(f"GitHub API {method} {url} failed: {exc.reason}") from exc


def api_json(
    method: str,
    url: str,
    token: str,
    payload: dict | None = None,
    *,
    allow_not_found: bool = False,
) -> dict | list | None:
    data = None
    headers = None
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers = {"Content-Type": "application/json"}
    raw = api_request(
        method,
        url,
        token,
        data=data,
        headers=headers,
        allow_not_found=allow_not_found,
    )
    if not raw:
        return None
    return json.loads(raw.decode("utf-8"))


def upload_asset(url: str, token: str, path: Path) -> dict:
    raw = api_request(
        "POST",
        url,
        token,
        data=path.read_bytes(),
        headers={"Content-Type": "application/zip"},
    )
    if not raw:
        raise SystemExit("GitHub asset upload returned no response")
    return json.loads(raw.decode("utf-8"))


def default_release_body(version: str) -> str:
    return release_memo(version)


def publish_release(
    api_base: str,
    repo: str,
    token: str,
    version: str,
    tag: str,
    assets: list[Path],
    notes_file: Path | None,
) -> None:
    api_base = api_base.rstrip("/")
    repo_api = f"{api_base}/repos/{repo}"
    upload_base = github_upload_base(api_base)
    tag_url = f"{repo_api}/releases/tags/{urllib.parse.quote(tag, safe='')}"
    release = api_json("GET", tag_url, token, allow_not_found=True)
    if release is None:
        if notes_file is not None:
            body = notes_file.read_text(encoding="utf-8")
        else:
            body = default_release_body(version)
        try:
            target = git_output("rev-parse", "HEAD")
        except (OSError, subprocess.CalledProcessError):
            target = ""
        payload = {
            "tag_name": tag,
            "name": f"Extended Radios {version}",
            "body": body,
            "draft": False,
            "prerelease": False,
        }
        if target:
            payload["target_commitish"] = target
        release = api_json("POST", f"{repo_api}/releases", token, payload)
        if not isinstance(release, dict):
            raise SystemExit("GitHub release creation returned no release object")
        log(f"  release:     created {release.get('html_url') or tag}")
    else:
        if not isinstance(release, dict):
            raise SystemExit("GitHub release lookup returned an unexpected response")
        log(f"  release:     using existing {release.get('html_url') or tag}")
    release_id = release.get("id")
    if not isinstance(release_id, int):
        raise SystemExit("GitHub release response has no numeric id")
    existing = {
        asset.get("name"): asset.get("id")
        for asset in release.get("assets", [])
        if isinstance(asset, dict)
    }
    for asset in assets:
        existing_id = existing.get(asset.name)
        if existing_id is not None:
            log(f"  asset:       replacing {asset.name}")
            api_request("DELETE", f"{repo_api}/releases/assets/{existing_id}", token)
        query = urllib.parse.urlencode({"name": asset.name})
        result = upload_asset(
            f"{upload_base}/repos/{repo}/releases/{release_id}/assets?{query}",
            token,
            asset,
        )
        log(
            f"  asset:       uploaded {asset.name} -> "
            f"{result.get('browser_download_url') or '(no url)'}"
        )


def forgejo_api_request(
    method: str,
    url: str,
    token: str,
    *,
    data: bytes | None = None,
    headers: dict[str, str] | None = None,
    allow_not_found: bool = False,
) -> bytes | None:
    request_headers = {
        "Authorization": f"token {token}",
        "User-Agent": USER_AGENT,
        "Accept": "application/json",
    }
    if headers:
        request_headers.update(headers)
    request = urllib.request.Request(url, data=data, headers=request_headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.read()
    except urllib.error.HTTPError as exc:
        if allow_not_found and exc.code == 404:
            return None
        detail = exc.read(4000).decode("utf-8", "replace").strip()
        raise SystemExit(
            f"Forgejo API {method} {url} failed: HTTP {exc.code}: {detail}"
        ) from exc
    except urllib.error.URLError as exc:
        raise SystemExit(f"Forgejo API {method} {url} failed: {exc.reason}") from exc


def forgejo_api_json(
    method: str,
    url: str,
    token: str,
    payload: dict | None = None,
    *,
    allow_not_found: bool = False,
) -> dict | list | None:
    data = None
    headers = None
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers = {"Content-Type": "application/json"}
    raw = forgejo_api_request(
        method,
        url,
        token,
        data=data,
        headers=headers,
        allow_not_found=allow_not_found,
    )
    if not raw:
        return None
    return json.loads(raw.decode("utf-8"))


def forgejo_upload_asset(url: str, token: str, path: Path) -> dict:
    boundary = "----extended-radios-" + hashlib.sha256(os.urandom(32)).hexdigest()[:24]
    filename = path.name.replace('"', "_")
    header = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="attachment"; filename="{filename}"\r\n'
        "Content-Type: application/zip\r\n\r\n"
    ).encode("utf-8")
    footer = f"\r\n--{boundary}--\r\n".encode("utf-8")
    data = header + path.read_bytes() + footer
    raw = forgejo_api_request(
        "POST",
        url,
        token,
        data=data,
        headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
    )
    if not raw:
        raise SystemExit("Forgejo asset upload returned no response")
    return json.loads(raw.decode("utf-8"))


def publish_forgejo_release(
    base_url: str,
    repo: str,
    token: str,
    version: str,
    tag: str,
    assets: list[Path],
    notes_file: Path | None,
) -> None:
    api_base = f"{base_url.rstrip('/')}/api/v1/repos/{repo}"
    tag_url = f"{api_base}/releases/tags/{urllib.parse.quote(tag, safe='')}"
    release = forgejo_api_json("GET", tag_url, token, allow_not_found=True)
    if release is None:
        if notes_file is not None:
            body = notes_file.read_text(encoding="utf-8")
        else:
            body = default_release_body(version)
        try:
            target = git_output("rev-parse", "HEAD")
        except (OSError, subprocess.CalledProcessError):
            target = ""
        payload = {
            "tag_name": tag,
            "name": f"Extended Radios {version}",
            "body": body,
            "draft": False,
            "prerelease": False,
        }
        if target:
            payload["target_commitish"] = target
        release = forgejo_api_json("POST", f"{api_base}/releases", token, payload)
        if not isinstance(release, dict):
            raise SystemExit("Forgejo release creation returned no release object")
        log(f"  release:     created {release.get('html_url') or tag}")
    else:
        if not isinstance(release, dict):
            raise SystemExit("Forgejo release lookup returned an unexpected response")
        log(f"  release:     using existing {release.get('html_url') or tag}")
    release_id = release.get("id")
    if not isinstance(release_id, int):
        raise SystemExit("Forgejo release response has no numeric id")
    existing = {
        asset.get("name"): asset.get("id")
        for asset in release.get("assets", [])
        if isinstance(asset, dict)
    }
    for asset in assets:
        existing_id = existing.get(asset.name)
        if existing_id is not None:
            log(f"  asset:       replacing {asset.name}")
            forgejo_api_request(
                "DELETE",
                f"{api_base}/releases/{release_id}/assets/{existing_id}",
                token,
            )
        query = urllib.parse.urlencode({"name": asset.name})
        result = forgejo_upload_asset(
            f"{api_base}/releases/{release_id}/assets?{query}",
            token,
            asset,
        )
        log(
            f"  asset:       uploaded {asset.name} -> "
            f"{result.get('browser_download_url') or '(no url)'}"
        )


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out-dir", default=str(ROOT / "release"), help="output folder (default: release/)")
    ap.add_argument(
        "--build-plugin",
        dest="build_plugin",
        action="store_true",
        help="run ./build.sh before packaging",
    )
    # Backwards-compatible alias for older scripts.
    ap.add_argument("--build-dll", dest="build_plugin", action="store_true", help=argparse.SUPPRESS)
    ap.add_argument(
        "--build-builder",
        action="store_true",
        help="run scripts/build-builder.sh before packaging",
    )
    ap.add_argument(
        "--builder-exe",
        default=str(DEFAULT_BUILDER_EXE),
        help="portable builder executable (default: builder/portable/radios-builder.exe)",
    )
    ap.add_argument(
        "--publish",
        action="store_true",
        help="create/update the selected GitHub or Forgejo release and upload the built zip",
    )
    ap.add_argument(
        "--backend",
        choices=("auto", "github", "forgejo"),
        default="auto",
        help="release backend for --publish (default: auto from origin remote or environment)",
    )
    ap.add_argument("--tag", help="release tag when publishing (default: v<version>)")
    ap.add_argument("--notes-file", help="markdown file to use as the release body")
    args = ap.parse_args(argv)

    publish_target = None
    if args.publish:
        token = release_token()
        backend = detect_backend(args.backend)
        if backend == "github":
            base_url, repo = github_coordinates()
        else:
            base_url, repo = forgejo_coordinates()
        publish_target = (backend, base_url, repo, token)

    if args.build_plugin:
        build_script = ROOT / "build.sh"
        if not build_script.is_file():
            raise SystemExit(f"missing {build_script}")
        log("== building clean VISE plugin")
        subprocess.run(["bash", str(build_script)], cwd=ROOT, check=True)

    if args.build_builder:
        builder_script = ROOT / "scripts" / "build-builder.sh"
        if not builder_script.is_file():
            raise SystemExit(f"missing {builder_script}")
        log("== building portable builder")
        subprocess.run(["bash", str(builder_script)], cwd=ROOT, check=True)

    version = read_version()
    out_dir = Path(args.out_dir).expanduser().resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    folder_name = f"extended-radios-{version}"
    folder = out_dir / folder_name
    builder_exe = Path(args.builder_exe).expanduser().resolve()
    log(f"== assembling {folder}")
    build_release_tree(folder, version, builder_exe)

    zip_path = out_dir / f"{folder_name}.zip"
    digest = write_zip(folder, zip_path, folder_name)
    count = sum(1 for path in folder.rglob("*") if path.is_file())
    log(f"== built {folder_name}: {count} files")
    log(f"  folder:  {folder}")
    log(f"  zip:     {zip_path}")
    log(f"  sha256:  {digest}")
    if publish_target is not None:
        backend, base_url, repo, token = publish_target
        tag = args.tag or f"v{version}"
        notes_file = Path(args.notes_file).expanduser().resolve() if args.notes_file else None
        if notes_file is not None and not notes_file.is_file():
            raise SystemExit(f"missing release notes file: {notes_file}")
        log(f"== publishing {tag} to {backend} {base_url}/{repo}")
        publish = publish_forgejo_release if backend == "forgejo" else publish_release
        publish(
            base_url,
            repo,
            token,
            version,
            tag,
            [zip_path],
            notes_file,
        )
        log(f"== published {tag}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
