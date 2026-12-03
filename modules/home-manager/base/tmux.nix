{
  config,
  lib,
  pkgs,
  ...
}:
{
  xdg.configFile."tmux/user.conf".source = config.lib.file.mkFlakeSymlink ./tmux.conf;

  programs.tmux = {
    enable = true;
    extraConfig = ''
      unbind r
      bind-key r source-file ${config.xdg.configHome}/tmux/tmux.conf \; display-message "tmux.conf reloaded"

      set-option -g default-command "$SHELL"
      source-file ${config.xdg.configHome}/tmux/user.conf
    '';
    plugins = with pkgs.unstable.tmuxPlugins; [ yank ];
  };

  programs.zsh.initContent = builtins.readFile ./tmux.sh;

  # Running tmux servers keep the "already sourced" guards in their global
  # environment, so new panes would skip the regenerated session variables.
  # Clearing them makes new panes re-source the current files without
  # restarting the server.
  home.activation.tmuxRefreshEnv = lib.hm.dag.entryAfter [ "writeBoundary" ] ''
    for socket in "''${TMUX_TMPDIR:-/tmp}/tmux-$(id -u)"/*; do
      [ -S "$socket" ] || continue
      for var in \
        __HM_SESS_VARS_SOURCED \
        __HM_ZSH_SESS_VARS_SOURCED \
        __NIXOS_SET_ENVIRONMENT_DONE \
        __NIX_DARWIN_SET_ENVIRONMENT_DONE; do
        run ${lib.getExe config.programs.tmux.package} -S "$socket" set-environment -gu "$var" 2>/dev/null || true
      done
    done
  '';

  home.packages = with pkgs.unstable; [
    tmux-sessionizer
  ];
}
