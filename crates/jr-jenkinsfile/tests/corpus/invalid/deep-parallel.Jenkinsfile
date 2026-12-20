// `parallel` under sequential stages that are already inside a `parallel`.
pipeline {
    agent any
    stages {
        stage('Outer') {
            parallel {
                stage('Branch') {
                    stages {
                        stage('Sequential') {
                            parallel {
                                stage('Too deep') {
                                    steps { echo 'x' }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
