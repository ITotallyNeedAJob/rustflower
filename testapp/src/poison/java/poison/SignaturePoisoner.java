package poison;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.function.UnaryOperator;
import java.util.stream.Stream;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FieldNode;
import org.objectweb.asm.tree.MethodNode;

/**
 * Writes copies of compiled classes with deliberately corrupted Signature
 * attributes. The JVM ignores Signature, so the poisoned classes still run;
 * they are purely a test input for the sanitizer.
 */
public final class SignaturePoisoner {
    private SignaturePoisoner() {
    }

    public static void main(String[] args) throws IOException {
        if (args.length != 2) {
            System.err.println("usage: SignaturePoisoner <input-classes-dir> <output-dir>");
            System.exit(2);
        }

        Path input = Path.of(args[0]);
        Path output = Path.of(args[1]);
        Files.createDirectories(output);

        int count = 0;
        try (Stream<Path> paths = Files.walk(input)) {
            List<Path> classes = paths.filter(p -> p.toString().endsWith(".class")).sorted().toList();
            for (Path path : classes) {
                byte[] poisoned = poison(Files.readAllBytes(path), count++);
                Path target = output.resolve(input.relativize(path));
                Files.createDirectories(target.getParent());
                Files.write(target, poisoned);
            }
        }
        System.out.println("poisoned " + count + " class file(s)");
    }

    private static byte[] poison(byte[] bytes, int ordinal) {
        ClassReader reader = new ClassReader(bytes);
        ClassNode node = new ClassNode();
        reader.accept(node, 0);

        switch (ordinal % 4) {
            case 0 -> poisonFirstSignature(node, SignaturePoisoner::unboundTypeVar);
            case 1 -> poisonFirstSignature(node, SignaturePoisoner::erasureMismatch);
            case 2 -> poisonFirstSignature(node, SignaturePoisoner::truncated);
            case 3 -> poisonLastSignature(node, SignaturePoisoner::unboundTypeVar);
            default -> throw new AssertionError();
        }

        ClassWriter writer = new ClassWriter(0);
        node.accept(writer);
        return writer.toByteArray();
    }

    private static void poisonFirstSignature(ClassNode node, UnaryOperator<String> mutation) {
        if (node.signature != null) {
            node.signature = mutation.apply(node.signature);
            return;
        }
        for (FieldNode field : node.fields) {
            if (field.signature != null) {
                field.signature = mutation.apply(field.signature);
                return;
            }
        }
        for (MethodNode method : node.methods) {
            if (method.signature != null) {
                method.signature = mutation.apply(method.signature);
                return;
            }
        }
    }

    private static void poisonLastSignature(ClassNode node, UnaryOperator<String> mutation) {
        boolean changed = false;
        for (MethodNode method : node.methods) {
            if (method.signature != null) {
                method.signature = mutation.apply(method.signature);
                changed = true;
            }
        }
        if (!changed) {
            for (FieldNode field : node.fields) {
                if (field.signature != null) {
                    field.signature = mutation.apply(field.signature);
                    changed = true;
                }
            }
        }
        if (!changed && node.signature != null) {
            node.signature = mutation.apply(node.signature);
        }
    }

    /** Inserts a type variable that is never declared in scope. */
    private static String unboundTypeVar(String sig) {
        int open = sig.indexOf('<');
        if (open < 0) {
            return "TX;" + sig;
        }
        int close = sig.indexOf('>', open);
        if (close < 0) {
            return sig.substring(0, Math.min(sig.length(), 4));
        }
        return sig.substring(0, open + 1) + "TX;" + sig.substring(close);
    }

    /** Changes a reference parameter to int in the signature only, leaving the descriptor alone. */
    private static String erasureMismatch(String sig) {
        int paren = sig.indexOf('(');
        if (paren < 0) {
            return sig;
        }
        int i = paren + 1;
        while (i < sig.length() && sig.charAt(i) == '[') {
            i++;
        }
        if (i < sig.length() && sig.charAt(i) == 'L') {
            int end = sig.indexOf(';', i);
            if (end > 0) {
                return sig.substring(0, i) + "I" + sig.substring(end + 1);
            }
        }
        return sig;
    }

    /** Produces a syntactically incomplete signature. */
    private static String truncated(String sig) {
        return sig.substring(0, Math.min(sig.length(), 8));
    }
}
