pipeline {
    agent {
        node {
            label 'big'
            customWorkspace '/tmp/ws'
        }
    }
    stages {
        stage('Docker') {
            agent {
                docker {
                    image 'maven:3-eclipse-temurin-21'
                    args '-v $HOME/.m2:/root/.m2'
                    reuseNode true
                }
            }
            steps { sh 'mvn -v' }
        }
        stage('Dockerfile') {
            agent { dockerfile true }
            steps { sh 'true' }
        }
        stage('Kubernetes') {
            agent {
                kubernetes {
                    yaml '''
                        apiVersion: v1
                        kind: Pod
                    '''
                }
            }
            steps { sh 'true' }
        }
        stage('No agent') {
            agent none
            steps { echo 'flyweight' }
        }
    }
}
