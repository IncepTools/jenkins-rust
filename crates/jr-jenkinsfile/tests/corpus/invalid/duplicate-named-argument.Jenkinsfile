// Groovy itself rejects a named argument given twice.
pipeline {
    agent any
    stages {
        stage('A') {
            steps {
                echo message: 'a', message: 'b'
            }
        }
    }
}
