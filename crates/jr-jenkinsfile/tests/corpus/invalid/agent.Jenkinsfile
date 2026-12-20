pipeline {
    agent label 'linux'
    stages {
        stage('Two types') {
            agent {
                label 'a'
                docker { image 'x' }
            }
            steps { echo 'a' }
        }
        stage('Empty') {
            agent { }
            steps { echo 'b' }
        }
        stage('No argument') {
            agent
            steps { echo 'c' }
        }
    }
}
