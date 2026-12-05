# https://nixos.org/manual/nixos/stable/#module-services-postgres-upgrading
{
  lib,
  coreutils,
  gawk,
  gnugrep,
  gnused,
  postgresql_19,
  writeShellApplication,
}:
let
  newPostgres = postgresql_19;
in
writeShellApplication {
  name = "upgrade-pg-cluster";
  runtimeInputs = [
    coreutils
    gawk
    gnugrep
    gnused
  ];
  meta.platforms = lib.platforms.linux;
  text = ''
    if [ "$(id -u)" -ne 0 ]; then
      echo "error: upgrade-pg-cluster must be run as root" >&2
      exit 1
    fi

    old_postgres="$(command -v postgres || true)"
    if [ -z "$old_postgres" ]; then
      echo "error: could not find existing postgres binary in PATH" >&2
      exit 1
    fi
    OLDBIN="$(dirname "$(readlink -f "$old_postgres")")"

    old_pgdata="$(
      systemctl show postgresql.service -p Environment --value 2>/dev/null \
        | tr ' ' '\n' \
        | sed -n 's/^PGDATA=//p' \
        | head -n 1 || true
    )"
    if [ -z "$old_pgdata" ]; then
      old_major="$("$OLDBIN/postgres" --version | sed -E 's/.* ([0-9]+)\..*/\1/')"
      old_pgdata="/var/lib/postgresql/$old_major"
    fi
    OLDDATA="$old_pgdata"

    export NEWDATA="/var/lib/postgresql/${newPostgres.psqlSchema}"
    export NEWBIN="${newPostgres}/bin"
    export OLDDATA
    export OLDBIN

    if [ "$OLDDATA" = "$NEWDATA" ]; then
      echo "error: old and new data directories are both $NEWDATA" >&2
      exit 1
    fi
    if [ ! -f "$OLDDATA/PG_VERSION" ]; then
      echo "error: $OLDDATA does not contain PG_VERSION" >&2
      exit 1
    fi
    if [ -e "$NEWDATA" ] && [ -n "$(ls -A "$NEWDATA")" ]; then
      echo "error: target directory $NEWDATA already exists and is non-empty" >&2
      exit 1
    fi

    initdb_args=(-U postgres)
    if systemctl is-active --quiet postgresql.service; then
      IFS='|' read -r encoding lc_collate lc_ctype < <(
        cd /
        sudo -u postgres "$OLDBIN/psql" -d postgres -AtF '|' -c \
          "SELECT pg_encoding_to_char(encoding), datcollate, datctype FROM pg_database WHERE datname = 'template1';"
      )
      [ -n "$encoding" ] && initdb_args+=(--encoding="$encoding")
      [ -n "$lc_collate" ] && initdb_args+=(--lc-collate="$lc_collate")
      [ -n "$lc_ctype" ] && initdb_args+=(--lc-ctype="$lc_ctype")
    fi

    if "$OLDBIN/pg_controldata" "$OLDDATA" | grep -qE '^Data page checksum version:\s*0$'; then
      initdb_args+=(--no-data-checksums)
    fi

    mapfile -t active_dependents < <(
      systemctl list-units --type=service --state=active --plain --no-legend \
        'hydra-*' 'prometheus-postgres-exporter*' \
        | awk '{print $1}'
    )
    if [ "''${#active_dependents[@]}" -gt 0 ]; then
      echo "Stopping dependent services: ''${active_dependents[*]}"
      systemctl stop "''${active_dependents[@]}"
    fi
    systemctl stop postgresql.service

    install -d -m 0700 -o postgres -g postgres "$NEWDATA"
    cd "$NEWDATA"
    sudo -u postgres "$NEWBIN/initdb" -D "$NEWDATA" "''${initdb_args[@]}"

    sudo -u postgres "$NEWBIN/pg_upgrade" \
      --old-datadir "$OLDDATA" --new-datadir "$NEWDATA" \
      --old-bindir "$OLDBIN" --new-bindir "$NEWBIN" \
      "$@"

    if [[ " $* " != *" --check "* ]]; then
      echo ""
      echo "Upgrade complete. Next steps:"
      echo "  1. Deploy the updated NixOS configuration (with services.postgresql.package = pkgs.postgresql_${newPostgres.psqlSchema})."
      echo "  2. Run: sudo -u postgres vacuumdb --all --analyze-in-stages"
      echo "  3. Once verified, remove the old cluster: rm -rf $OLDDATA"
    fi
  '';
}
