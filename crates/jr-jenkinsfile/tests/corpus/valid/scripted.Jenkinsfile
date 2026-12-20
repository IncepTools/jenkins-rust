// A Scripted Pipeline: only Groovy syntax is checked.
def platforms = ['linux', 'windows']
def branches = [:]

for (p in platforms) {
    def platform = p
    branches[platform] = {
        node(platform) {
            try {
                checkout scm
                sh "make PLATFORM=${platform}"
            } catch (err) {
                currentBuild.result = 'FAILURE'
                throw err
            }
            finally {
                deleteDir()
            }
        }
    }
}

stage('Build') {
    parallel branches
}

if (env.BRANCH_NAME == 'main'
        && currentBuild.resultIsBetterOrEqualTo('SUCCESS')) {
    stage('Deploy') {
        node {
            sh './deploy.sh'
        }
    }
} else {
    echo 'skipping deploy'
}
