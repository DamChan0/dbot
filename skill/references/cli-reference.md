# Dbot CLI reference

Generated from the release binary’s `--help` output.

## `dbot --help`

```text
Delegate coding tasks and multi-phase missions

Usage: dbot <COMMAND>

Commands:
  daemon    Run the engine in the foreground
  run       Run a single task and collect its result
  wait      Wait for solo runs to settle without polling
  workers   List persistent named workers
  ask       From within a worker, ask a question and wait for the answer
  mission   Manage missions
  remove    Move finished (done, failed, cancelled) missions to history
  history   List the missions in history (newest first)
  status    Show missions and their tasks
  todo      List or change a mission's checklist
  approve   Approve a mission's plan
  reject    Reject a mission's plan; the planner runs again with the reason
  retry     Run a failed, blocked or stuck task again (a blocked mission resumes). After a usage limit, switch with --agent/--model: the mission (or a named worker) keeps it
  answer    Answer a worker's question
  send      Message a running worker's inbox (TARGET = task id), the lead (TARGET = lead), or every running task of a mission (--broadcast MISSION, TEXT only). Inside a worker ($DBOT_TASK) the message says which task sent it
  cancel    Cancel a mission and stop its workers
  tail      Print the recent output of a PTY session
  watch     Live board of missions and tasks (approve, retry, cancel, attach); one snapshot when not on a terminal
  ws        Manage workspaces (a folder, its notes and its lead)
  chat      Talk to a workspace's lead; prints its reply
  usage     Show AI usage limits
  reviewer  Show or change the agent and model that review missions' work. With AGENT: saves it to the config file and applies it to the next review task of every mission (running tasks and per-mission overrides are not affected)
  worker    Show or change the agent and model that plan, recon and implement missions (and run their QA verify/UI checks). With AGENT: saves it to the config file and applies it to the next such task of every mission (running tasks and per-mission overrides are not affected)
  models    List the models the engine offers (omp's), one selector per line
  skill     Manage the bundled agent skill
  session   Register agent sessions that are in dbot mode (used by `/dbot-mode`)
  help      Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `dbot daemon --help`

```text
Run the engine in the foreground

Usage: dbot daemon

Options:
  -h, --help  Print help
```

## `dbot run --help`

```text
Run a single task and collect its result

Usage: dbot run [OPTIONS] <TASK>

Arguments:
  <TASK>  Task description or @path/to/spec.md

Options:
      --cwd <CWD>                Working directory (defaults to the workspace directory or the current directory)
      --workspace <WORKSPACE>    
      --agent <AGENT>            [possible values: omp, claude, codex]
      --model <MODEL>            
      --difficulty <DIFFICULTY>  [possible values: simple, moderate, complex]
      --worker <WORKER>          Queue on a named worker, retaining its conversation across runs
      --worktree <WORKTREE>      [possible values: new]
      --name <NAME>              Branch name for the new worktree
      --after <AFTER>            Run only after this run or mission finishes successfully. Repeatable
      --qa                       
      --mcp <NAME>               Give the slim worker this MCP server from your harness config. Repeatable
      --skill <NAME>             Give the slim worker this skill from your harness skills. Repeatable
      --file <PATH>              
      --detach                   Print the run id immediately without waiting
      --json                     
  -h, --help                     Print help
```

## `dbot wait --help`

```text
Wait for solo runs to settle without polling

Usage: dbot wait [OPTIONS] [IDS]...

Arguments:
  [IDS]...  

Options:
      --all   Wait for every currently unsettled solo run
      --json  
  -h, --help  Print help
```

## `dbot workers --help`

```text
List persistent named workers

Usage: dbot workers [OPTIONS]

Options:
      --json  
  -h, --help  Print help
```

## `dbot ask --help`

```text
From within a worker, ask a question and wait for the answer

Usage: dbot ask <QUESTION>

Arguments:
  <QUESTION>  

Options:
  -h, --help  Print help
```

## `dbot mission --help`

```text
Manage missions

Usage: dbot mission <COMMAND>

Commands:
  create  Start a new mission
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `dbot remove --help`

```text
Move finished (done, failed, cancelled) missions to history

Usage: dbot remove <MISSIONS>...

Arguments:
  <MISSIONS>...  

Options:
  -h, --help  Print help
```

## `dbot history --help`

```text
List the missions in history (newest first)

Usage: dbot history [OPTIONS]

Options:
      --json  
  -h, --help  Print help
```

## `dbot status --help`

```text
Show missions and their tasks

Usage: dbot status [OPTIONS]

Options:
      --json  
  -h, --help  Print help
```

## `dbot todo --help`

```text
List or change a mission's checklist

Usage: dbot todo [OPTIONS] <MISSION>

Arguments:
  <MISSION>  

Options:
      --done <ID>  
      --undo <ID>  
  -h, --help       Print help
```

## `dbot approve --help`

```text
Approve a mission's plan

Usage: dbot approve <MISSION>

Arguments:
  <MISSION>  

Options:
  -h, --help  Print help
```

## `dbot reject --help`

```text
Reject a mission's plan; the planner runs again with the reason

Usage: dbot reject <MISSION> [REASON]

Arguments:
  <MISSION>  
  [REASON]   What to change; the next planner prompt includes it

Options:
  -h, --help  Print help
```

## `dbot retry --help`

```text
Run a failed, blocked or stuck task again (a blocked mission resumes). After a usage limit, switch with --agent/--model: the mission (or a named worker) keeps it

Usage: dbot retry [OPTIONS] <TASK>

Arguments:
  <TASK>  

Options:
      --agent <AGENT>  
      --model <MODEL>  Model for the agent; without --agent it stays on the task's agent
  -h, --help           Print help
```

## `dbot answer --help`

```text
Answer a worker's question

Usage: dbot answer [OPTIONS] <TASK> <TEXT>

Arguments:
  <TASK>  
  <TEXT>  

Options:
      --force  Type into the session even if the task asked nothing
  -h, --help   Print help
```

## `dbot send --help`

```text
Message a running worker's inbox (TARGET = task id), the lead (TARGET = lead), or every running task of a mission (--broadcast MISSION, TEXT only). Inside a worker ($DBOT_TASK) the message says which task sent it

Usage: dbot send [OPTIONS] <TARGET TEXT>...

Arguments:
  <TARGET TEXT>...  TARGET TEXT, or TEXT with --broadcast

Options:
      --broadcast <MISSION>    
      --workspace <WORKSPACE>  The lead's workspace (w0); default: $DBOT_WORKSPACE, else the sender's
      --file <PATH>            
  -h, --help                   Print help
```

## `dbot cancel --help`

```text
Cancel a mission and stop its workers

Usage: dbot cancel <MISSION>

Arguments:
  <MISSION>  

Options:
  -h, --help  Print help
```

## `dbot tail --help`

```text
Print the recent output of a PTY session

Usage: dbot tail <SESSION>

Arguments:
  <SESSION>  

Options:
  -h, --help  Print help
```

## `dbot watch --help`

```text
Live board of missions and tasks (approve, retry, cancel, attach); one snapshot when not on a terminal

Usage: dbot watch [OPTIONS]

Options:
      --mission <MISSION>    Only this mission (all its tasks, even when done)
      --interval <INTERVAL>  Seconds between refreshes; daemon events refresh at once [default: 2]
  -h, --help                 Print help
```

## `dbot ws --help`

```text
Manage workspaces (a folder, its notes and its lead)

Usage: dbot ws <COMMAND>

Commands:
  create  Add a workspace
  list    List workspaces
  rm      Remove a workspace (its folder or worktree is kept)
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `dbot chat --help`

```text
Talk to a workspace's lead; prints its reply

Usage: dbot chat [OPTIONS] <WORKSPACE> <TEXT>

Arguments:
  <WORKSPACE>  Workspace id (w0)
  <TEXT>       

Options:
      --file <PATH>  
  -h, --help         Print help
```

## `dbot usage --help`

```text
Show AI usage limits

Usage: dbot usage [OPTIONS]

Options:
      --refresh  Skip the daemon's 2-minute cache
  -h, --help     Print help
```

## `dbot reviewer --help`

```text
Show or change the agent and model that review missions' work. With AGENT: saves it to the config file and applies it to the next review task of every mission (running tasks and per-mission overrides are not affected)

Usage: dbot reviewer [OPTIONS] [AGENT]

Arguments:
  [AGENT]  Agent to review with (omp, claude, codex, or one from [agents] in the config)

Options:
      --model <MODEL>  Model for that agent (default: its own)
  -h, --help           Print help
```

## `dbot worker --help`

```text
Show or change the agent and model that plan, recon and implement missions (and run their QA verify/UI checks). With AGENT: saves it to the config file and applies it to the next such task of every mission (running tasks and per-mission overrides are not affected)

Usage: dbot worker [OPTIONS] [AGENT]

Arguments:
  [AGENT]  Agent to work with (omp, claude, codex, or one from [agents] in the config)

Options:
      --model <MODEL>  Model for that agent (default: its own)
  -h, --help           Print help
```

## `dbot models --help`

```text
List the models the engine offers (omp's), one selector per line

Usage: dbot models [OPTIONS]

Options:
      --refresh  Skip the daemon's 10-minute cache
  -h, --help     Print help
```

## `dbot skill --help`

```text
Manage the bundled agent skill

Usage: dbot skill [OPTIONS] <COMMAND>

Commands:
  status     Show the installed skill version, agent skills and commands, and Herdr integrations
  install    Install or update the bundled skill, agent skills and commands, and Herdr integrations
  uninstall  Remove the bundled skill and its managed agent and Herdr entries
  help       Print this message or the help of the given subcommand(s)

Options:
      --json  Print machine-readable installation status
  -h, --help  Print help
```

## `dbot session --help`

```text
Register agent sessions that are in dbot mode (used by `/dbot-mode`)

Usage: dbot session <COMMAND>

Commands:
  attach  Register (or refresh) a session in dbot mode. Run by the dbot-mode extension each turn
  detach  Remove a session from dbot mode
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `dbot mission create --help`

```text
Start a new mission

Usage: dbot mission create [OPTIONS] <TITLE>

Arguments:
  <TITLE>  

Options:
      --cwd <CWD>                    Working directory for the workers (default: the workspace's, else the current one)
      --workspace <WORKSPACE>        Workspace id (w0); default: $DBOT_WORKSPACE
      --agent <AGENT>                Run every role of the mission on this agent (omp, claude, codex) instead of the configured ones; no automatic switching happens afterwards
      --model <MODEL>                Model for that agent (default: its own); needs --agent
      --review-agent <REVIEW_AGENT>  Run only the review roles (QA review) of the mission on this agent; --agent still moves every other role
      --review-model <REVIEW_MODEL>  Model for --review-agent (default: its own); needs --review-agent
      --mcp <NAME>                   Give the slim workers this MCP server from your harness config. Repeatable
      --skill <NAME>                 Give the slim workers this skill from your harness skills. Repeatable
  -h, --help                         Print help
```

## `dbot ws create --help`

```text
Add a workspace

Usage: dbot ws create [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --cwd <CWD>          Folder of the workspace (default: current directory)
      --branch <BRANCH>    Work on this git branch in a new worktree (created when missing)
      --notes <NOTES>      Notes every worker and the lead get [default: ""]
      --context <CONTEXT>  File to read first; repeatable
      --lead <LEAD>        Lead agent: omp, claude or codex
      --model <MODEL>      Model of the lead and of the workers on the same CLI (default: the CLI's own)
      --effort <EFFORT>    Reasoning effort: auto, low, medium or high
  -h, --help               Print help
```

## `dbot ws list --help`

```text
List workspaces

Usage: dbot ws list

Options:
  -h, --help  Print help
```

## `dbot ws rm --help`

```text
Remove a workspace (its folder or worktree is kept)

Usage: dbot ws rm <ID>

Arguments:
  <ID>  

Options:
  -h, --help  Print help
```

## `dbot skill status --help`

```text
Show the installed skill version, agent skills and commands, and Herdr integrations

Usage: dbot skill status [OPTIONS]

Options:
      --json  Print machine-readable installation status
  -h, --help  Print help
```

## `dbot skill install --help`

```text
Install or update the bundled skill, agent skills and commands, and Herdr integrations

Usage: dbot skill install [OPTIONS]

Options:
      --force             Replace conflicting entries, moving them to backups first
      --json              Print machine-readable installation status
  -y, --yes               Install all defaults without asking (agents and CI: always pass this)
      --only <LIST>       Install only these: claude, omp, codex, pi, gemini, cursor, agents, herdr
      --skip <LIST>       Install everything except these (same names as --only)
      --no-omp-allowlist  Do not add dbot to OMP's skills.includeSkills
  -h, --help              Print help
```

## `dbot skill uninstall --help`

```text
Remove the bundled skill and its managed agent and Herdr entries

Usage: dbot skill uninstall [OPTIONS]

Options:
      --json  Print machine-readable installation status
  -h, --help  Print help
```

## `dbot session attach --help`

```text
Register (or refresh) a session in dbot mode. Run by the dbot-mode extension each turn

Usage: dbot session attach [OPTIONS] --harness <HARNESS> --id <ID>

Options:
      --harness <HARNESS>  Agent harness of the session (omp, pi, claude)
      --id <ID>            
      --cwd <CWD>          Default: the current directory
      --title <TITLE>      
      --pid <PID>          The session's process; it is dropped once that process is gone
      --json               
  -h, --help               Print help
```

## `dbot session detach --help`

```text
Remove a session from dbot mode

Usage: dbot session detach --id <ID>

Options:
      --id <ID>  
  -h, --help     Print help
```

## `dbot help help`

```text
Print this message or the help of the given subcommand(s)

Usage: dbot help [COMMAND]...

Arguments:
  [COMMAND]...  Print help for the subcommand(s)
```
