import com.helger.phoxtrot.xdm.PhoxtrotVersion;
import com.helger.phoxtrot.xpath.CompiledXPath;
import com.helger.phoxtrot.xpath.XPathCompiler;
import com.helger.phoxtrot.xpath.XPathException;
import com.helger.phoxtrot.xpath.context.StaticContext;
import com.helger.phoxtrot.xpath.serialize.SerializationParams;
import com.helger.phoxtrot.xpath.serialize.XdmSerializer;
import com.helger.phoxtrot.xpath.value.XdmSequence;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;

/**
 * Evaluates every /w/q/NNNNN.xq as one XPath 3.1 expression without a context item and leaves
 * NNNNN.out (the result serialized as JSON), NNNNN.err and NNNNN.rc in /out: status 0, or 2 with
 * a `  <code> <first line of the description>` line for an XPath error, or 1 with the exception
 * for anything else. Run as a single source file; `--version` prints the engine's version line.
 */
public final class PhoxtrotExpressions {
  private static void write(final String name, final String suffix, final String text) throws Exception {
    Files.write(new File("/out", name + suffix).toPath(), text.getBytes(StandardCharsets.UTF_8));
  }

  private static String firstLine(final String text) {
    return text == null ? "" : text.split("\n", -1)[0];
  }

  public static void main(final String[] args) throws Exception {
    if (args.length > 0 && args[0].equals("--version")) {
      System.out.println("phoxtrot " + PhoxtrotVersion.BUILD_VERSION);
      return;
    }
    final File[] queries = new File("/w/q").listFiles((dir, name) -> name.endsWith(".xq"));
    Arrays.sort(queries);
    for (final File file : queries) {
      final String name = file.getName().substring(0, file.getName().length() - 3);
      final String text = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8);
      String out = "";
      String err = "";
      int status = 0;
      try {
        final CompiledXPath compiled = XPathCompiler.compile(text, new StaticContext());
        final XdmSequence result = compiled.evaluate(compiled.createDynamicContext());
        out = XdmSerializer.serialize(result, new SerializationParams().setMethod(SerializationParams.METHOD_JSON));
      } catch (final XPathException e) {
        status = 2;
        err = "  " + e.getCode() + " " + firstLine(e.getDescription()) + "\n";
      } catch (final Throwable e) {
        status = 1;
        err = e.getClass().getName() + ": " + firstLine(e.getMessage()) + "\n";
      }
      write(name, ".out", out);
      write(name, ".err", err);
      write(name, ".rc", status + "\n");
    }
  }
}
