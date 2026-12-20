#!/usr/bin/env groovy
@Library('shared-lib@1.0') _
import groovy.json.JsonOutput
import java.util.*

def helper(String name) {
    return "hello ${name}"
}

pipeline {
    agent any
    stages {
        stage('Use helper') {
            steps {
                echo helper('world')
                script {
                    echo JsonOutput.toJson([a: 1]); echo 'two statements on a line'
                }
            }
        }
    }
}
