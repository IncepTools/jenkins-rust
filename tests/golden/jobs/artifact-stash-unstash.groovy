// Golden case artifact-stash-unstash (tests/golden/corpus.toml), on one node.
// The restored tree is listed with hashes in the console and archived, so both the console and
// the artifacts show what unstash restored. Modification times are not part of this check.
node {
    sh '''set +x
rm -rf tree restored
mkdir -p tree/a/b tree/skip-dir
printf 'one\\n' > tree/one.txt
printf 'two\\n' > tree/a/two.txt
printf 'three\\n' > tree/a/b/three.txt
printf 'excluded by pattern\\n' > tree/a/drop.skip
printf 'excluded directory\\n' > tree/skip-dir/file.txt
printf 'hidden\\n' > tree/.hidden
'''
    stash name: 'golden', includes: 'tree/**', excludes: '**/*.skip,tree/skip-dir/**'
    dir('restored') {
        unstash 'golden'
    }
    sh '''set +x
cd restored
find . -type d | LC_ALL=C sort
find . -type f | LC_ALL=C sort | xargs sha256sum
# unstash sets each file's time to when it was restored; fix it so the zip download, which
# carries it, is the same on both controllers.
find . -exec touch -h -d '2020-01-02T03:04:05Z' {} +
'''
    archiveArtifacts artifacts: 'restored/**', defaultExcludes: false
}
