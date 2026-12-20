// `when` nesting and matrix axes as the validator accepts them (milestone 2).
pipeline {
    agent none
    stages {
        stage('Release') {
            when {
                beforeAgent true
                allOf {
                    branch 'main'
                    not { changeRequest() }
                    anyOf {
                        environment name: 'DEPLOY', value: 'true'
                        expression { return params.DEPLOY }
                    }
                }
            }
            agent { label 'linux' }
            steps {
                echo 'release'
            }
        }
        stage('Matrix') {
            matrix {
                axes {
                    axis {
                        name 'PLATFORM'
                        values 'linux', 'windows'
                    }
                    axis {
                        name 'RETRIES'
                        values 1, 2
                    }
                }
                excludes {
                    exclude {
                        axis {
                            name 'PLATFORM'
                            notValues 'linux'
                        }
                        axis {
                            name 'RETRIES'
                            values 2
                        }
                    }
                }
                stages {
                    stage('Test') {
                        steps {
                            echo "${PLATFORM} ${RETRIES}"
                        }
                    }
                }
            }
        }
        stage('Parallel with sequential stages') {
            parallel {
                stage('A') {
                    stages {
                        stage('A1') {
                            steps { echo 'a1' }
                        }
                    }
                }
                stage('B') {
                    steps { echo 'b' }
                }
            }
        }
    }
}
