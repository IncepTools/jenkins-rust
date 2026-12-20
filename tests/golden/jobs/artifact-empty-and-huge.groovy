// Golden case artifact-empty-and-huge (tests/golden/corpus.toml), at local size.
// A zero-byte file and a 64 MiB file (the corpus asks for 5 GiB; see tests/equivalence/README.md).
// 64 MiB still spans many of the adapter's 1 MiB read windows, which is what ranged reads test.
node {
    sh '''set +x
rm -rf out && mkdir out
: > out/empty.bin
seq -w 0 9999999 | head -c 67108864 > out/large.bin
find out -exec touch -h -d '2020-01-02T03:04:05Z' {} +
'''
    archiveArtifacts artifacts: 'out/**'
}
