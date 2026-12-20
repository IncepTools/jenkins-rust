// Nested `when` conditions (milestone 2).
pipeline {
    agent any
    stages {
        stage('A') {
            when {
                allOf { }
                not {
                    branch 'a'
                    branch 'b'
                }
                anyOf('x') {
                    branch 'c'
                }
                branch('main') {
                    tag 'v1'
                }
            }
            steps {
                echo 'a'
            }
        }
    }
}
