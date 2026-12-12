import com.helger.diver.api.coord.DVRCoordinate;
import com.helger.io.resource.FileSystemResource;
import com.helger.json.IJsonObject;
import com.helger.json.JsonObject;
import com.helger.json.serialize.JsonWriter;
import com.helger.json.serialize.JsonWriterSettings;
import com.helger.phive.api.execute.ValidationExecutionManager;
import com.helger.phive.api.executorset.IValidationExecutorSet;
import com.helger.phive.api.executorset.ValidationExecutorSetRegistry;
import com.helger.phive.api.result.ValidationResultList;
import com.helger.phive.peppol.PeppolValidation;
import com.helger.phive.result.json.PhiveJsonHelper;
import com.helger.phive.xml.source.IValidationSourceXML;
import com.helger.phive.xml.source.ValidationSourceXML;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Validates the staged documents with phive's Peppol validation execution sets and writes phive's
 * JSON result of each to /out. Run as a single source file; the argument is a task list of
 * `<file name in /w/in><TAB><VESID>` lines.
 */
public final class PhiveRecord {
  public static void main(final String[] args) throws Exception {
    final ValidationExecutorSetRegistry<IValidationSourceXML> registry = new ValidationExecutorSetRegistry<>();
    PeppolValidation.initStandard(registry);

    final List<String[]> tasks = new ArrayList<>();
    final Map<String, IValidationExecutorSet<IValidationSourceXML>> sets = new HashMap<>();
    for (final String line : Files.readAllLines(new File(args[0]).toPath(), StandardCharsets.UTF_8)) {
      if (line.isEmpty())
        continue;
      final String[] fields = line.split("\t");
      tasks.add(fields);
      if (!sets.containsKey(fields[1])) {
        final IValidationExecutorSet<IValidationSourceXML> ves =
            registry.getOfID(DVRCoordinate.parseOrNull(fields[1]));
        if (ves == null) {
          System.err.println("unknown VESID " + fields[1]);
          System.exit(3);
        }
        sets.put(fields[1], ves);
      }
    }

    for (final String[] task : tasks) {
      final IValidationExecutorSet<IValidationSourceXML> ves = sets.get(task[1]);
      final ValidationResultList list = ValidationExecutionManager.executeValidation(ves,
          ValidationSourceXML.create(new FileSystemResource(new File("/w/in", task[0]))));
      final IJsonObject json = new JsonObject();
      PhiveJsonHelper.applyValidationResultList(json, ves, list, Locale.US);
      final String name = task[0].substring(0, task[0].lastIndexOf('.')) + ".json";
      Files.write(new File("/out", name).toPath(),
          new JsonWriter(JsonWriterSettings.DEFAULT_SETTINGS).writeAsString(json).getBytes(StandardCharsets.UTF_8));
    }
  }
}
