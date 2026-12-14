const base = "https://download.jetbrains.com/language-server/intellij-server"
const file = "pkgs/intellij-server/package.nix"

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

  # build.txt sits near the start of the archive, so bsdtar exits long before the full download
  let out = (^curl -fsSL --compressed $vsix | ^bsdtar -xOf - extension/server/build.txt | complete).stdout
  | str trim
  | str replace "ILS-" ""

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
  let text = open --raw $file
  let old = $text | parse --regex '\n  version = "([^"]*)";' | get 0.capture0
  let new = latest-version

  if $new == $old {
    print $"intellij-server already at ($new)"
    return
  }

  let updated = ["-aarch64.sit" ".sit" "-aarch64.tar.gz" ".tar.gz"] | reduce --fold ($text | str replace --regex '(\n  version = ")[^"]*"' $"${1}($new)\"") {|suffix, acc|
    let escaped = $suffix | str replace --all "." '\.'
    $acc | str replace --regex ('(url = "\$\{base\}' + $escaped + '";\n\s*hash = ")[^"]*"') $"${1}(source-hash $new $suffix)\""
  }

  $updated | save --force $file
  print $"intellij-server ($old) -> ($new)"
}
