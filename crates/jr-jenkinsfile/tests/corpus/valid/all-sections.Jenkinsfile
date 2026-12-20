// Every top-level section the Declarative parser accepts.
pipeline {
    agent { label 'linux' }
    environment {
        CC = 'clang'
        DEPLOY_TO = "staging-${env.BRANCH_NAME}"
        TOKEN = credentials('example-credential-id')
    }
    tools {
        maven 'maven-3'
    }
    options {
        timeout(time: 1, unit: 'HOURS')
        buildDiscarder(logRotator(numToKeepStr: '10'))
        disableConcurrentBuilds()
        skipDefaultCheckout()
    }
    parameters {
        string(name: 'TARGET', defaultValue: 'all', description: 'What to build')
        booleanParam(name: 'DRY_RUN', defaultValue: true)
        choice(name: 'LEVEL', choices: ['low', 'high'])
    }
    triggers {
        cron('H 4 * * 1-5')
        pollSCM('H/15 * * * *')
    }
    libraries {
        lib('shared-lib@main')
    }
    stages {
        stage('Build') {
            when {
                beforeAgent true
                anyOf {
                    branch 'main'
                    expression { return params.TARGET == 'all' }
                }
            }
            options {
                retry(2)
            }
            steps {
                sh 'make'
                sh(script: 'make test', returnStatus: true)
                dir('docs') {
                    sh 'make html'
                }
                withEnv(['A=1']) {
                    timeout(5) {
                        echo "inside"
                    }
                }
                script {
                    def files = findFiles(glob: '**/*.xml')
                    if (files.size() > 0) {
                        currentBuild.description = "${files.size()} reports"
                    }
                }
            }
            post {
                failure {
                    echo 'stage failed'
                }
            }
        }
        stage('Approve') {
            input {
                message 'Deploy?'
                ok 'Yes'
                submitter 'admins'
                parameters {
                    string(name: 'WHO', defaultValue: 'me')
                }
            }
            steps {
                echo "Approved by ${WHO}"
            }
        }
    }
    post {
        always {
            junit '**/target/*.xml'
        }
        changed { echo 'changed' }
        fixed { echo 'fixed' }
        regression { echo 'regression' }
        aborted { echo 'aborted' }
        success { echo 'success' }
        unsuccessful { echo 'unsuccessful' }
        unstable { echo 'unstable' }
        failure { echo 'failure' }
        notBuilt { echo 'notBuilt' }
        cleanup { deleteDir() }
    }
}
