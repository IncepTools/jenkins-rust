// Golden case fingerprint-upstream-downstream (tests/golden/corpus.toml), job A.
// Produces a fixed file and records its fingerprint with the artifact.
node {
    writeFile file: 'golden-fingerprint.txt', text: 'golden fingerprint fixture\n'
    archiveArtifacts artifacts: 'golden-fingerprint.txt', fingerprint: true
}
