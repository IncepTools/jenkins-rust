pipeline {
    agent any
    stages {
        stage('Outer') {
            environment { LEVEL = 'outer' }
            stages {
                stage('Inner A') { steps { echo 'a' } }
                stage('Inner B') {
                    when { not { branch 'main' } }
                    steps { echo 'b' }
                }
            }
            post {
                success { echo 'outer ok' }
            }
        }
    }
}
