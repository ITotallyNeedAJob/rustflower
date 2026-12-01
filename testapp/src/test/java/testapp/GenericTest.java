package testapp;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;

class GenericTest {
    @Test
    void nestedGenericSignatureSurvivesCompilation() {
        Map<String, List<? extends Integer>> data = new LinkedHashMap<>();
        data.put("values", List.of(1, 2, 3));
        assertEquals(6, new Generic<>(data).sumAll());
    }

    @Test
    void recordComponentsRoundTrip() {
        Widget<Integer> widget = new Widget<>("w", List.of(7), 7);
        assertEquals("w", widget.name());
        assertEquals(List.of(7), widget.values());
        assertEquals(7, widget.head());
        assertTrue(widget.toString().contains("Widget"));
    }

    @Test
    void innerClassSignatureRoundTrips() {
        Generic.Pair<String, Integer> pair = new Generic.Pair<>();
        pair.entries.put("k", List.of(9));
        assertEquals("k", pair.first().getKey());
    }
}
