// Golden case log-parallel-steps (tests/golden/corpus.toml).
// Two branches interleave their output. The order is set by sleeps 1.5 s apart, so both
// controllers write the same interleaving: a race between branches would be a difference that
// has nothing to do with log storage.
node {
    parallel(
        alpha: {
            echo 'alpha: line 1'
            sleep time: 3000, unit: 'MILLISECONDS'
            echo 'alpha: line 2, after beta line 1'
            sh '''set +x
printf 'alpha: shell line 1\\nalpha: shell line 2\\n'
'''
        },
        beta: {
            sleep time: 1500, unit: 'MILLISECONDS'
            echo 'beta: line 1'
            sleep time: 6000, unit: 'MILLISECONDS'
            echo 'beta: line 2, after alpha has finished'
        }
    )
    echo 'after parallel'
}
