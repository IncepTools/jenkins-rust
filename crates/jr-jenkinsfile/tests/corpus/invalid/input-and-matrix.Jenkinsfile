pipeline {
    agent none
    stages {
        stage('Ask') {
            input {
                ok 'Go'
                timeout 5
            }
            steps { echo 'x' }
        }
        stage('Matrix') {
            matrix {
                axes { }
                excludes { }
                parallel { }
            }
        }
        stage('Matrix nesting') {
            matrix {
                axes {
                    axis {
                        name 'A'
                        values '1', '2'
                    }
                }
                stages {
                    stage('In matrix') {
                        parallel {
                            stage('P') { steps { echo 'p' } }
                        }
                    }
                }
            }
        }
    }
}
