pipeline {
    agent any
    stages {
        stage('A') { steps { echo 'a' } }
    }
    post {
        always { echo 'one' }
        always { echo 'two' }
        sometimes { echo 'no' }
        success
        failure { }
        echo 'not a condition'
    }
}
