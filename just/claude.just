# Claude Code sessions are started by HQ, so these core recipe names are n/a stubs here.

_cc_na := "n/a: Claude Code sessions are started from HQ, not from this repo"

# n/a: start Claude session 1
[group('claude')]
cc-1:
    @echo '{{ _cc_na }}'

# n/a: start Claude session 2
[group('claude')]
cc-2:
    @echo '{{ _cc_na }}'

# n/a: start a Claude session for a slot
[group('claude')]
cc-up *args:
    @echo '{{ _cc_na }}'

# n/a: close a Claude session
[group('claude')]
cc-down *args:
    @echo '{{ _cc_na }}'

# n/a: list this repo's Claude sessions
[group('claude')]
cc-ls:
    @echo '{{ _cc_na }}'

# n/a: start the Remote Control server
[group('claude')]
cc-rc *args:
    @echo '{{ _cc_na }}'

# n/a: close the Remote Control server
[group('claude')]
cc-rc-down:
    @echo '{{ _cc_na }}'

# n/a: autostart the Remote Control server
[group('claude')]
cc-rc-autostart *args:
    @echo '{{ _cc_na }}'
