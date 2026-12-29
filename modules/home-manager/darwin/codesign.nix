{
  config,
  lib,
  ...
}:
let
  cfg = config.local.codesign;
in
{
  options.local.codesign = {
    identity = lib.mkOption {
      type = lib.types.str;
      default = "Local Code Signing";
      description = ''
        Name of a code-signing identity in the login keychain, created with
        scripts/create-codesign-identity.sh.
      '';
    };
    packages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [ ];
      description = ''
        Packages whose Applications/*.app bundles are copied to ~/Applications
        and re-signed with the local identity. macOS ties TCC grants (Full Disk
        Access, etc.) to the code signature; store builds are ad-hoc signed, so
        the grant is lost whenever the build changes.
      '';
    };
  };

  config = lib.mkIf (cfg.packages != [ ]) {
    home.activation.localCodesign = lib.hm.dag.entryAfter [ "writeBoundary" ] ''
      identity=${lib.escapeShellArg cfg.identity}
      apps="${config.home.homeDirectory}/Applications"
      state="${config.xdg.stateHome}/local-codesign"

      if ! /usr/bin/security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
        warnEcho "Code signing identity \"$identity\" not found; run scripts/create-codesign-identity.sh"
      else
        run mkdir -p "$apps" "$state"
        for pkg in ${lib.escapeShellArgs cfg.packages}; do
          for src in "$pkg"/Applications/*.app; do
            [ -d "$src" ] || continue
            name="$(basename "$src")"
            app="$apps/$name"
            stamp="$state/$name"
            # Re-sign only when the store path changed, so unchanged apps keep
            # their signature and stay running-safe.
            if [ "$(readlink "$stamp" 2>/dev/null)" != "$src" ] || [ ! -d "$app" ]; then
              run rm -rf "$app"
              run /usr/bin/ditto "$src" "$app"
              run chmod -R u+w "$app"
              run /usr/bin/codesign --force --deep --sign "$identity" "$app"
              # Recorded only after signing succeeds so a failure retries.
              run ln -sfn "$src" "$stamp"
            fi
          done
        done
      fi
    '';
  };
}
