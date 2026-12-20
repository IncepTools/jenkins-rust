pipeline {
    agent any
    stages {
        stage('Build') {
            steps {
                def version = '1.0'
                version = '2.0'
                if (version) {
                    echo version
                }
                currentBuild.description = 'x'
                env.FOO.trim()
                deleteDir
                dir('sub') {
                    for (int i = 0; i < 3; i++) { echo "${i}" }
                }
                script {
                    def ok = 'anything goes in script'
                    if (ok) { currentBuild.description = ok }
                }
            }
        }
    }
}
