// A shared library's vars/buildPipeline.groovy: the Pipeline is defined inside call().
def call(Map config = [:]) {
    if (config.fast) {
        pipeline {
            agent any
            stages {
                stage('Fast') {
                    steps { echo 'fast' }
                }
            }
        }
    } else {
        pipeline {
            agent any
            stages {
                stage('Full') {
                    steps { echo "full ${config.name}" }
                }
            }
        }
    }
}
