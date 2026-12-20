pipeline {
    agent any
    stages {
        stage('Build') { steps { echo '1' } }
        stage('Test') { steps { echo '2' } }
        stage('Build') { steps { echo '3' } }
        stage('Nested') {
            stages {
                stage('Build') { steps { echo 'different list, allowed' } }
            }
        }
    }
}
