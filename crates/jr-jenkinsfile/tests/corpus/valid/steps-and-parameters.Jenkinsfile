// Common steps called the ways the Declarative validator accepts (milestone 2).
pipeline {
    agent any
    options {
        buildDiscarder(logRotator(numToKeepStr: '10'))
        timeout(time: 1, unit: 'HOURS')
        timestamps()
    }
    triggers {
        cron('H 4 * * 1-5')
    }
    parameters {
        string(name: 'TARGET', defaultValue: 'all', description: 'What to build')
        booleanParam(name: 'DEPLOY', defaultValue: false)
    }
    stages {
        stage('Build') {
            options {
                retry(2)
            }
            steps {
                sh 'make'
                sh script: 'make test', returnStatus: true
                sh(label: 'package', script: 'make package')
                echo "target ${params.TARGET}"
                'echo' 'a step named by a string'
                dir('out') {
                    writeFile file: 'a.txt', text: 'a'
                    archiveArtifacts artifacts: '*.txt', fingerprint: true
                }
                retry(3) {
                    sleep 1
                }
                timeout(5) {
                    input 'Continue?'
                }
                withEnv(['A=1']) {
                    echo 'with env'
                }
                lock('shared-resource') {
                    echo 'locked'
                }
                catchError(buildResult: 'SUCCESS', stageResult: 'UNSTABLE') {
                    error 'tolerated'
                }
                junit testResults: 'reports/*.xml', allowEmptyResults: true
                stash name: 'out', includes: 'out/**'
                script {
                    def anything = [1, 2].collect { it * 2 }
                    foo bar: 1
                }
            }
        }
        stage('Fan out') {
            steps {
                parallel(
                    first: { echo 'first' },
                    second: { echo 'second' },
                    failFast: true
                )
            }
        }
    }
    post {
        always {
            deleteDir()
        }
    }
}
