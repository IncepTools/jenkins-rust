pipeline {
    agent any
    agent none
    stages {
        stage('A') {
            steps { echo 'a' }
            steps { echo 'b' }
        }
    }
    stages {
        stage('B') { steps { echo 'b' } }
    }
}
