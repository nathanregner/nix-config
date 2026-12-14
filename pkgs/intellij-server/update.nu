const base = "https://download.jetbrains.com/language-server/intellij-server"
const lock = "pkgs/intellij-server/version.lock"

# The server has no public version feed; the only place its build number is published is
# build.txt inside the JetBrains VS Code extension, which bundles the server.
def latest-version [] {
  let vsix = http post --content-type application/json --headers { Accept: "application/json;api-version=7.1-preview.1" } https://marketplace.visualstudio.com/_apis/public/gallery/extensionquery {
    filters: [{ criteria: [{ filterType: 7, value: "JetBrains.intellij-server" }] }]
    flags: 914
  }
  | get results.0.extensions.0.versions.0.files
  | where assetType == "Microsoft.VisualStudio.Services.VSIXPackage"
  | get 0.source

  # remotezip fetches only the zip directory and build.txt via range requests, not the whole 400MB+ extension
  let dir = mktemp --directory
  ^remotezip -d $dir $vsix extension/server/build.txt | complete | ignore
  let build = $dir | path join extension/server/build.txt
  let out = if ($build | path exists) { open --raw $build | str trim | str replace "ILS-" "" } else { "" }
  rm --recursive --force $dir

  if $out !~ '^\d+\.\d+\.\d+$' {
    error make { msg: $"could not determine server version, got: '($out)'" }
  }
  $out
}

def source-hash [version: string, suffix: string] {
  # a .sit is a plain zip; the name makes the unpacker treat it as one
  let name = if ($suffix | str ends-with ".sit") { "source.zip" } else { "source.tar.gz" }
  let raw = ^nix-prefetch-url --unpack --name $name $"($base)/($version)/intellij-server-($version)($suffix)"
  | lines
  | last
  ^nix hash convert --hash-algo sha256 --to sri $raw | str trim
}

def main [] {
  let old = open --raw $lock | from json | get version
  let new = latest-version

  if $new == $old {
    print $"intellij-server already at ($new)"
    return
  }

  let suffixes = {
    aarch64-darwin: "-aarch64.sit"
    x86_64-darwin: ".sit"
    aarch64-linux: "-aarch64.tar.gz"
    x86_64-linux: ".tar.gz"
  }

  {
    version: $new
    hashes: ($suffixes | items {|system, suffix| [$system (source-hash $new $suffix)] } | into record)
  }
  | to json --indent 2
  | $in + "\n"
  | save --force $lock

  print $"intellij-server ($old) -> ($new)"
}
