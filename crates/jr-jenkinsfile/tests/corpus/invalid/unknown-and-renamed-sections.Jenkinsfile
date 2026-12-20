pipeline {
    agent any
    stage('Build') {
        steps { echo 'x' }
    }
    properties {
        buildDiscarder(logRotator(numToKeepStr: '5'))
    }
    jobProperties { }
    notifications { }
    postBuild { }
    wrappers { }
    stages {
        stage('A') { steps { echo 'a' } }
    }
    def x = 1
}
