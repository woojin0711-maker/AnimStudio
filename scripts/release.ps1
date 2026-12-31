# Publishes the version in Cargo.toml as a GitHub release, built on this machine.
#
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1            publish
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1 -WhatIf    rehearse: all but the publishing
#
# Run it on the commit that is already pushed as origin/main, with the version raised. It tests
# and builds in release mode, waits for that commit's CI, then pushes the tag and uploads the exes.
# Messages are ASCII because Windows PowerShell reads a script without a BOM in the system codepage.
[CmdletBinding(SupportsShouldProcess)]
param()
$ErrorActionPreference = 'Stop'

# A native command does not stop the script by failing, so its exit code is checked here.
function Invoke-Step([string]$What, [scriptblock]$Do) {
    Write-Host "== $What"
    $global:LASTEXITCODE = 0
    & $Do
    if ($LASTEXITCODE -ne 0) { throw "$What failed (exit code $LASTEXITCODE)." }
}

Set-Location (Split-Path $PSScriptRoot)

if (git status --porcelain) { throw 'There are uncommitted changes. Commit them first.' }
$tag = 'v' + (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value

Invoke-Step 'Fetch origin/main' { git fetch --quiet origin main }
$sha = git rev-parse HEAD
if ($sha -ne (git rev-parse FETCH_HEAD)) { throw 'HEAD is not origin/main. Push this commit to main first.' }

# Installed apps compare the newest tag with their own version, so a tag is never reused.
if ((git ls-remote --tags origin "refs/tags/$tag") -and -not $WhatIfPreference) {
    throw "$tag is already on GitHub. Raise the version in Cargo.toml. (If its release is missing: gh workflow run release.yml --ref $tag)"
}

# One release cache for every worktree, apart from target\release so that an open AnimStudio
# does not block the build.
$env:CARGO_TARGET_DIR = Join-Path (Split-Path (git rev-parse --path-format=absolute --git-common-dir)) 'target\dist'
Invoke-Step 'Test' { cargo test --workspace --release }
Invoke-Step 'Build' { cargo build --workspace --release }

# The tests above ran on this machine; CI ran them on a clean one.
$run = gh run list --workflow ci --branch main --event push --commit $sha --limit 1 --json databaseId,status,conclusion,headSha,headBranch,event | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw "CI lookup failed for $sha." }
if ($run -and ($run.headSha -cne $sha -or $run.headBranch -cne 'main' -or $run.event -cne 'push')) {
    throw "Expected a main push CI run for $sha."
}
if (-not $run) { throw "No CI run for $sha yet. Wait a moment and run this again." }
if ($run.status -ne 'completed') {
    Invoke-Step 'Wait for CI' { gh run watch $run.databaseId --exit-status }
} elseif ($run.conclusion -ne 'success') {
    throw "CI did not pass for $sha ($($run.conclusion))."
}

$out = Join-Path $env:CARGO_TARGET_DIR 'release'
if ($PSCmdlet.ShouldProcess("$tag at $sha", 'Push the tag and publish the release')) {
    # The in-app updater downloads the asset named AnimStudio.exe.
    Copy-Item "$out\anim_app.exe" "$out\AnimStudio.exe" -Force
    Invoke-Step 'Tag' { git tag $tag }
    Invoke-Step 'Push the tag' { git push origin "refs/tags/$tag" }
    Invoke-Step 'Publish' { gh release create $tag "$out\AnimStudio.exe" "$out\anim_mcp.exe" --title $tag --verify-tag --generate-notes }
    Write-Host "Published $tag"
}
