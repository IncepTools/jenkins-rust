// Golden case fingerprint-upstream-downstream (tests/golden/corpus.toml), job B.
// Uses the same bytes as job A and records the fingerprint, so the fingerprint names job A's
// build as its origin and lists both jobs as usages.
node {
    writeFile file: 'golden-fingerprint.txt', text: 'golden fingerprint fixture\n'
    fingerprint 'golden-fingerprint.txt'
}
