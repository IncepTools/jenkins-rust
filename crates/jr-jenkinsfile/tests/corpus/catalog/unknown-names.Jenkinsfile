// Names that only a step catalogue can judge: warnings with the built-in catalogue, errors
// with a complete one exported from the controller (milestone 2).
pipeline {
    agent {
        kubernetes {
            yaml 'kind: Pod'
        }
    }
    options {
        noSuchOption()
    }
    triggers {
        noSuchTrigger('x')
    }
    parameters {
        noSuchParam(name: 'X')
    }
    tools {
        noSuchTool 'x'
    }
    stages {
        stage('A') {
            agent {
                docker {
                    image 'alpine'
                    noSuchConfig 'x'
                }
            }
            options {
                buildDiscarder(logRotator(numToKeepStr: '1'))
            }
            when {
                noSuchCondition 'x'
            }
            steps {
                noSuchStep 'x'
            }
        }
    }
}
