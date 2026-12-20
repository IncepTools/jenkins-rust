// options, triggers, parameters, libraries, tools, input and post entries (milestone 2).
pipeline {
    agent any
    libraries {
        lib('shared@main')
        'not a lib call'
    }
    options {
        timestamps()
        timestamps()
        skipDefaultCheckout() { }
    }
    triggers {
        [$class: 'TimerTrigger', spec: '@daily']
        cron(foo { -> '@daily' })
    }
    parameters {
        booleanParam(defaultValue: true, 'flag')
    }
    tools {
        maven
    }
    stages {
        stage('Ask') {
            input {
                message 'Deploy?'
                message 'Really?'
            }
            steps {
                echo 'ok'
            }
        }
    }
    post { }
}
