{
  config,
  pkgs,
  lib,
  ...
}:
{
  programs.git = {
    enable = true;
    lfs.enable = true;
    maintenance.enable = true;
    signing.format = "ssh";
    settings = {
      alias = {
        convert-to-worktrees = "!${lib.getExe pkgs.local.git-convert-to-worktrees}";
        ddiff = "-c diff.external=difft diff";
        idiff = "difftool --dir-diff -t tev-dir";
        blame-ignore-rev = "!${
          pkgs.writers.writeNu "git-blame-ignore-rev" {
            makeWrapperArgs = [
              "--prefix"
              "PATH"
              ":"
              "${lib.makeBinPath [
                pkgs.git
                pkgs.fzf
              ]}"
            ];
          } ./git-blame-ignore-rev.nu
        }";
        default-branch = "!${pkgs.writers.writeBash "git-default-branch" ''
          ref=$(git symbolic-ref refs/remotes/''${remote:-origin}/HEAD)
          echo ''${ref##*/}
        ''}";
        # https://github.com/orgs/community/discussions/9632#discussioncomment-4702442
        diff-refactor = ''
          -c color.diff.oldMoved='white dim'
          -c color.diff.oldMovedAlternative='white dim'
          -c color.diff.newMoved='white dim'
          -c color.diff.newMovedAlternative='white dim'
          -c color.diff.newMovedDimmed='white dim'
          -c color.diff.newMovedAlternativeDimmed='white dim'
          diff --ignore-blank-lines --color-moved=dimmed-zebra --color-moved-ws=ignore-all-space --minimal'';
        dlog = "-c diff.external=difft log --ext-diff";
        dshow = "-c diff.external=difft show --ext-diff";
        gc-expire-all = ''
          -c gc.pruneExpire=now
          -c gc.reflogExpire=0
          -c gc.reflogExpireUnreachable=0
          -c gc.rerereresolved=0
          -c gc.rerereunresolved=0
          gc'';
      };
      branch = {
        sort = "-committerdate";
      };
      commit = {
        verbose = true;
      };
      diff = {
        algorithm = "histogram";
        colorMoved = "plain";
        mnemonicPrefix = true;
        renames = true;
        tool = lib.mkDefault "difftastic"; # https://difftastic.wilfred.me.uk/git.html
        guitool = "tev";
      };
      difftool = {
        difftastic.cmd = ''difft "$MERGED" "$LOCAL" "abcdef1" "100644" "$REMOTE" "abcdef2" "100644"'';
        tev.cmd = ''${lib.getExe pkgs.tev} "$LOCAL" "$REMOTE"'';
        tev-dir.cmd = ''${lib.getExe pkgs.local.git-tev-dirdiff} "$LOCAL" "$REMOTE"'';
        prompt = false;
      };
      fetch = {
        all = true;
        prune = true;
        pruneTags = true;
      };
      include = {
        path = "${config.xdg.configHome}/git/local";
      };
      merge = {
        conflictstyle = "zdiff3";
      };
      pager = {
        difftool = true;
      };
      pull = {
        rebase = true;
      };
      push = {
        autoSetupRemote = true;
      };
      rebase = {
        autostash = true;
        updateRefs = true;
      };
      rerere = {
        autoupdate = true;
        enabled = true;
      };
      tag = {
        sort = "version:refname";
      };
      user = {
        name = "Nathan Regner";
        email = "nathanregner@gmail.com";
      };
    };
    ignores = [
      ".devenv"
      ".direnv"
      ".local"
      ".neoconf.json"
      "Session.vim"
    ]
    ++ lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
      ".DS_Store"
    ];
  };

  # xdg.configFile."git/hooks/post-rewrite".source = pkgs.writers.writeNu "post-rewrite" {
  #   makeWrapperArgs = [
  #     "--prefix"
  #     "PATH"
  #     ":"
  #     "${lib.makeBinPath [ pkgs.git ]}"
  #   ];
  # } ./post-rewrite.nu;

  home.packages = with pkgs.unstable; [
    difftastic
    git-filter-repo
    pkgs.local.git-switch-worktrees
    local.git-prune-fork
  ];

  programs.zsh.initContent = lib.mkAfter ''
    source ${pkgs.local.git-switch-worktrees.passthru.shellIntegration}
  '';
}
