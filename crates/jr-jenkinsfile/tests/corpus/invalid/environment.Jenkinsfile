pipeline {
    agent any
    environment {
        GOOD = 'yes'
        GOOD = 'again'
        $DOLLAR = 'no'
        echo 'not an assignment'
    }
    stages {
        stage('A') {
            environment { }
            steps { echo 'a' }
        }
    }
}
