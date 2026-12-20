pipeline {
    agent none
    stages {
        stage('Outer') {
            agent { label 'x' }
            tools { maven 'm3' }
            parallel {
                stage('Inner') {
                    parallel {
                        stage('Deep') { steps { echo 'deep' } }
                    }
                }
            }
        }
    }
}
