// Golden case log-masked-secret (tests/golden/corpus.toml).
// The credential golden-masked-secret is a made-up fixture value defined by JCasC
// (docker/jenkins/equivalence/common.yaml). Jenkins masks the exact value; the encoded forms
// below are not masked by stock Jenkins either, and must come out the same on both sides.
node {
    withCredentials([string(credentialsId: 'golden-masked-secret', variable: 'GOLDEN_SECRET')]) {
        sh '''set +x
echo "plain: $GOLDEN_SECRET"
printf 'no newline after it: %s' "$GOLDEN_SECRET"; echo
echo "twice on one line: $GOLDEN_SECRET$GOLDEN_SECRET"
echo "base64: $(printf %s "$GOLDEN_SECRET" | base64)"
echo "hex: $(printf %s "$GOLDEN_SECRET" | od -An -tx1 | tr -d ' \\n')"
echo "upper case: $(printf %s "$GOLDEN_SECRET" | tr a-z A-Z)"
echo "split: $(printf %s "$GOLDEN_SECRET" | cut -c1-10) $(printf %s "$GOLDEN_SECRET" | cut -c11-)"
'''
        echo "echo step: ${GOLDEN_SECRET.length()} characters"
    }
}
