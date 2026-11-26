# Claude Code Remote Control sessions in tmux, named <machine>-<project>-<slot> (scripts/claude/claude-tmux.sh),
# and the per-project autostart of the Remote Control server (scripts/claude/claude-rc-autostart.sh).

# Start Claude session 1 if needed and attach to it
[group('claude')]
cc-1:
    scripts/claude/claude-tmux.sh up 1

# Start Claude session 2 if needed and attach to it
[group('claude')]
cc-2:
    scripts/claude/claude-tmux.sh up 2

# Start a Claude session for any slot (number or word) if needed and attach; extra args go to claude
[group('claude')]
[positional-arguments]
cc-up slot *args:
    scripts/claude/claude-tmux.sh up "$@"

# Close the Claude session of any slot
[group('claude')]
[positional-arguments]
cc-down slot:
    scripts/claude/claude-tmux.sh down "$@"

# List this machine's Claude sessions for this repo
[group('claude')]
cc-ls:
    scripts/claude/claude-tmux.sh ls

# Start the Remote Control server (spawns sessions from claude.ai/code and the mobile app) if needed and attach
[group('claude')]
[positional-arguments]
cc-rc *args:
    scripts/claude/claude-tmux.sh up rc "$@"

# Close the Remote Control server (an autostart timer brings it back within 5 minutes)
[group('claude')]
cc-rc-down:
    scripts/claude/claude-tmux.sh down rc

# Start this repo's Remote Control server at boot and restore it within 5 minutes (Linux: systemd user timer; macOS: launchd); args go to claude remote-control
[group('claude')]
[positional-arguments]
cc-rc-autostart *args:
    scripts/claude/claude-rc-autostart.sh on "$@"

# Stop autostarting this repo's Remote Control server (the running one stays)
[group('claude')]
cc-rc-autostart-off:
    scripts/claude/claude-rc-autostart.sh off

# List every project's Remote Control autostart on this machine
[group('claude')]
cc-rc-autostart-ls:
    scripts/claude/claude-rc-autostart.sh ls
