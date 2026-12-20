// Golden case artifact-edge-names (tests/golden/corpus.toml).
// Names come from octal escapes so the bytes on disk do not depend on any charset. Every
// mtime is fixed: archived files keep their mtime, and the zip download carries it.
node {
    sh '''set +x
rm -rf out
U=$(printf 'out/\\303\\274n\\303\\257c\\303\\266d\\303\\251')
J=$(printf '\\346\\227\\245\\346\\234\\254\\350\\252\\236 \\343\\203\\225\\343\\202\\241\\343\\202\\244\\343\\203\\253.txt')
L=out/long
for i in 1 2 3 4 5 6 7 8; do L="$L/directory-level-$i-with-a-long-name-aaaaaaaaaa"; done
mkdir -p 'out/with space' "$U" "$L" out/.dotdir out/empty/nested/deeper
printf 'space\\n' > 'out/with space/file name.txt'
printf 'unicode\\n' > "$U/$J"
printf 'long path\\n' > "$L/$(printf 'f%.0s' $(seq 1 200)).txt"
printf 'hidden\\n' > out/.hidden
printf 'in a dot directory\\n' > out/.dotdir/inner.txt
printf 'percent\\n' > 'out/percent%20name.txt'
printf 'hash\\n' > 'out/hash#name.txt'
printf 'symbols\\n' > "out/semi;colon & plus+equals=(1)[2]{3}'quote'.txt"
printf 'no extension\\n' > out/README
find out -exec touch -h -d '2020-01-02T03:04:05Z' {} +
'''
    archiveArtifacts artifacts: 'out/**', defaultExcludes: false
}
