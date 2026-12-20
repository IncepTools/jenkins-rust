pipeline {
    agent any
    environment {
        GREETING = "Hello ${env.USER ?: 'nobody'} and ${ [1, 2].collect { "n${it}" }.join(',') }"
        PLAIN = 'it\'s // not a comment'
    }
    stages {
        stage("Strings: \"quoted\" and /* not a comment */") {
            steps {
                sh '''
                    echo "multi-line"
                    echo 'with } and { braces'
                '''
                sh """
                    echo ${GREETING}
                """
                script {
                    def re = /a\/b[0-9]+/
                    def ds = $/c:\path\${x}$$/$
                    def ratio = 10 / 2 / 1
                    echo "${re} ${ds} ${ratio}"
                }
            }
        }
    }
}
