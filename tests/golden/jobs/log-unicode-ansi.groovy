// Golden case log-unicode-ansi (tests/golden/corpus.toml).
// The shell writes every byte from octal escapes, so nothing between this file and the console
// (XML, Groovy, the platform charset) can re-encode them. The echo step covers the Groovy path.
node {
    echo 'echo step: caf\u00e9 \u4e2d\u6587 \u05e9\u05dc\u05d5\u05dd \ud83d\ude00'
    sh '''set +x
printf 'two-byte: caf\\303\\251 na\\303\\257ve \\303\\274ber\\n'
printf 'three-byte: \\344\\270\\255\\346\\226\\207 \\346\\227\\245\\346\\234\\254\\350\\252\\236\\n'
printf 'four-byte emoji: \\360\\237\\230\\200 \\360\\237\\232\\200\\n'
printf 'emoji ZWJ sequence: \\360\\237\\221\\250\\342\\200\\215\\360\\237\\221\\251\\342\\200\\215\\360\\237\\221\\247\\n'
printf 'right-to-left: \\327\\251\\327\\234\\327\\225\\327\\235 \\331\\205\\330\\261\\330\\255\\330\\250\\330\\247 \\342\\200\\217mark\\n'
printf 'ANSI: \\033[31mred\\033[0m \\033[1;32mbold green\\033[0m \\033[38;5;208m256-colour\\033[0m \\033[48;2;10;20;30mtruecolour\\033[0m\\n'
printf 'ANSI cursor and erase: \\033[2K\\033[1Gredrawn\\n'
printf 'carriage return: before\\rafter\\r\\n'
printf 'tab\\tseparated\\tvalues\\n'
'''
}
