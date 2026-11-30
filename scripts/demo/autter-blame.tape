# Records assets/docs/autter-blame.gif. Run scripts/demo/setup-blame-demo.sh first,
# then from the repo root: vhs scripts/demo/autter-blame.tape
Output assets/docs/autter-blame.gif

Set Shell "bash"
Set FontFamily "Menlo"
Set FontSize 15
Set Width 1140
Set Height 720
Set Padding 24
Set Theme "Catppuccin Mocha"
Set WindowBar Colorful
Set BorderRadius 10
Set TypingSpeed 45ms
Set Framerate 20
Set CursorBlink false

Hide
Type "source /tmp/autter-demo/env.sh && cd /tmp/autter-demo/repo && clear" Enter
Sleep 800ms
Show

Sleep 500ms
Type "autter blame --date short ratelimit.py" Sleep 400ms Enter
Sleep 7500ms

Hide
Type "clear" Enter
Sleep 300ms
Show

Type "autter blame --why ratelimit.py:12" Sleep 400ms Enter
Sleep 7500ms
