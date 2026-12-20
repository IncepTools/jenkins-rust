// Step arguments the validator rejects, whatever the plugins (milestone 2).
pipeline {
    agent any
    stages {
        stage('Steps') {
            steps {
                sh 'make', returnStatus: true
                writeFile 'a.txt'
                echo foo: 'bar'
                sh returnStdout: true
                stage('inner') {
                    echo 'no stages in steps'
                }
                properties([])
                dir('x') {
                    parallel a: { echo 'a' }
                }
            }
        }
        stage('Parallel step') {
            steps {
                parallel(a: { echo 'a' }, b: 'not a closure', failFast: 'yes')
            }
        }
    }
}
