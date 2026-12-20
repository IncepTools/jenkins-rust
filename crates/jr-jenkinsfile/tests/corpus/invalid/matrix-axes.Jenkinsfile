// Matrix axes and excludes (milestone 2).
pipeline {
    agent any
    stages {
        stage('Matrix') {
            matrix {
                axes {
                    axis {
                        name 'OS'
                        values 'linux', 'linux'
                    }
                    axis {
                        name 'OS'
                        values 'mac'
                    }
                    axis {
                        name 'HY-PHEN'
                        values 'x'
                    }
                    axis {
                        values 'no name'
                    }
                    axis {
                        name "${dynamic}"
                        values 'x'
                    }
                }
                excludes {
                    exclude { }
                    exclude {
                        axis {
                            name 'OS'
                            values 'linux'
                            notValues 'mac'
                        }
                    }
                }
                stages {
                    stage('Test') {
                        steps { echo 'test' }
                    }
                }
            }
        }
    }
}
