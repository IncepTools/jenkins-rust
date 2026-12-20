pipeline {
    agent none
    stages {
        stage('Tests') {
            failFast true
            parallel {
                stage('Linux') {
                    agent { label 'linux' }
                    steps { sh './test.sh' }
                }
                stage('Windows') {
                    agent { label 'windows' }
                    steps { bat 'test.bat' }
                }
                stage('Sequential') {
                    stages {
                        stage('One') { steps { echo '1' } }
                        stage('Two') { steps { echo '2' } }
                    }
                }
            }
        }
    }
}
