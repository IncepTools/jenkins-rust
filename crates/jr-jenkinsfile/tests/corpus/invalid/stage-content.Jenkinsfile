pipeline {
    agent any
    stages {
        stage('Nothing') {
            environment { A = 'b' }
        }
        stage('Too much') {
            steps { echo 'a' }
            stages {
                stage('Inner') { steps { echo 'b' } }
            }
        }
        stage('Steps without block') {
            sh 'make'
            steps { echo 'ok' }
        }
        stage('No body')
        stage {
            steps { echo 'unnamed' }
        }
        echo 'not a stage'
    }
}
