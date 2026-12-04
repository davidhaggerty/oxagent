
import runpy, sys
sys.stdout.write("HELLO this is not json\n")
sys.stdout.flush()
runpy.run_string(open(sys.argv[1]).read())
