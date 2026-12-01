package testapp;

import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class Main {
    private Main() {
    }

    public static void main(String[] args) {
        Map<String, List<? extends Integer>> data = new LinkedHashMap<>();
        data.put("primes", List.of(2, 3, 5, 7));

        Generic<Integer> generic = new Generic<>(data);
        System.out.println("describe=" + generic.describe(List.of(1, 2), 3));
        System.out.println("sum=" + generic.sumAll());

        Widget<Integer> widget = new Widget<>("answer", List.of(42), 42);
        System.out.println("widget=" + widget);

        Generic.Pair<String, Integer> pair = new Generic.Pair<>();
        pair.entries.put("one", List.of(1));
        System.out.println("pair=" + pair.first());

        System.out.println("OK");
    }
}
