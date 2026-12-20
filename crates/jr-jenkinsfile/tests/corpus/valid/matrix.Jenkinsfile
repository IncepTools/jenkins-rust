pipeline {
    agent none
    stages {
        stage('BuildAndTest') {
            matrix {
                agent { label "${PLATFORM}-agent" }
                axes {
                    axis {
                        name 'PLATFORM'
                        values 'linux', 'windows', 'mac'
                    }
                    axis {
                        name 'BROWSER'
                        values 'firefox', 'chrome'
                    }
                }
                excludes {
                    exclude {
                        axis {
                            name 'PLATFORM'
                            values 'linux'
                        }
                        axis {
                            name 'BROWSER'
                            notValues 'firefox'
                        }
                    }
                }
                stages {
                    stage('Build') {
                        steps { echo "Do Build for ${PLATFORM} - ${BROWSER}" }
                    }
                }
            }
        }
    }
}
