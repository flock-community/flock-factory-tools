echo "checking for src/built.txt"
mkdir -p build && echo output > build/out.bin
test -f src/built.txt
