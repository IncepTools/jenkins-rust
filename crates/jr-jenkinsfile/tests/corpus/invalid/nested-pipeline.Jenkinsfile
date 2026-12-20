node {
    pipeline {
        agent any
    }
}
pipeline {
    agent any
    stages {
        stage('A') {
            steps {
                pipeline {
                    agent any
                }
            }
        }
    }
}
