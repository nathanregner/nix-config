use clap::{Parser, Subcommand, ValueEnum};

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum AgentKindArg {
    Claude,
    Agy,
}

#[derive(Parser)]
#[command(name = "amux", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Handle agent lifecycle hooks (Agent Plugins 1.1.0 / Claude Code)
    Hook {
        /// Agent kind recorded in status.json
        #[arg(long, value_enum)]
        agent: AgentKindArg,
    },
    /// Output status for tmux status bar
    StatusLine {
        /// Output all statuses with count=1 for testing
        #[arg(short, long)]
        test: bool,
    },
    /// List all agents with fzf for interactive selection
    List,
}
