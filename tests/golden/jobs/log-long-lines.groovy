// Golden case log-long-lines (tests/golden/corpus.toml).
// One 10 MiB line with no newline, then a step whose output ends without a newline.
node {
    sh '''set +x
head -c 10485760 /dev/zero | tr '\\000' 'x'
'''
    sh '''set +x
printf 'after the long line; this output ends without a newline'
'''
}
