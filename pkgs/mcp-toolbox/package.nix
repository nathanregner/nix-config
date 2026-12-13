{
  lib,
  buildGoModule,
  fetchFromGitHub,
  nix-update-script,
}:

buildGoModule (finalAttrs: {
  pname = "mcp-toolbox";
  version = "1.19.0";

  src = fetchFromGitHub {
    owner = "googleapis";
    repo = "mcp-toolbox";
    tag = "v${finalAttrs.version}";
    hash = "sha256-gZwWoqNv6dSKIiyzI1zFa3B+S/DZY7YjfguR8ifx6HM=";
  };

  patches = [ ./0001-feat-source-mysql-add-readOnly-option.patch ];

  vendorHash = "sha256-yQqAmv3ANJVa4eSO4ydhNG6E99il7lALuKQGKFtMnI4=";

  subPackages = [ "." ];

  ldflags = [
    "-s"
    "-w"
    "-X=main.version=${finalAttrs.version}"
  ];

  # Tests require network access and database connections
  doCheck = false;

  passthru.updateScript = nix-update-script {
    extraArgs = [ "--version=branch" ];
  };

  meta = {
    changelog = "https://github.com/googleapis/mcp-toolbox/releases/tag/v${finalAttrs.version}";
    description = "MCP Toolbox for Databases - an open source MCP server for databases";
    homepage = "https://github.com/googleapis/mcp-toolbox";
    license = lib.licenses.asl20;
    mainProgram = "mcp-toolbox";
    maintainers = [ ];
  };
})
