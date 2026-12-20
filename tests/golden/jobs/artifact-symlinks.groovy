// Golden case artifact-symlinks (tests/golden/corpus.toml).
// The same tree is archived twice: once following symbolic links (the archiveArtifacts default)
// and once not. /etc/os-release is the same file in both controller images.
node {
    sh '''set +x
rm -rf follow nofollow
for d in follow nofollow; do
  mkdir -p $d/real
  printf 'target\\n' > $d/real/target.txt
  ln -s real/target.txt $d/link-inside.txt
  ln -s real $d/link-dir
  ln -s /etc/os-release $d/link-outside-absolute
  ln -s ../../../../../../../../etc/os-release $d/link-outside-relative
  ln -s missing.txt $d/link-dangling
  find $d -exec touch -h -d '2020-01-02T03:04:05Z' {} +
done
'''
    archiveArtifacts artifacts: 'follow/**'
    archiveArtifacts artifacts: 'nofollow/**', followSymlinks: false
}
